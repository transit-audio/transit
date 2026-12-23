//! Kept recordings identified as passes (ADR 0039 amendment, A.4): identity, the kept folder and
//! its discovery, and the opening of a kept snapshot. Every file is written to a test folder;
//! nothing opens a device, and every identity and time is injected.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::check::{Standing, standing};
use super::*;
use fixture::{Extra, FRAMES, KEPT_AT, Setup, note, refused, tree, write_journal, write_take};
use serde_json::json;
use transit_model::UnplacedTake;

#[path = "tests_kept_pass_fixture.rs"]
pub(super) mod fixture;

#[path = "tests_kept_pass_check.rs"]
mod check_tests;

#[path = "tests_kept_pass_deps.rs"]
mod deps_tests;

#[path = "tests_kept_place_scene.rs"]
mod scene;

#[path = "tests_kept_place.rs"]
mod place_tests;

#[path = "tests_kept_place_new.rs"]
mod place_new_tests;

const P: PassId = PassId::from_bits(0x1111_2222_3333_4444_5555_6666_7777_8888);
const Q: PassId = PassId::from_bits(0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0000);

/// A document holding, in its current state and in the undo step before it, a pending entry of
/// the kept pass `P`, a legacy text entry, an untagged entry and the placed mark of `Q`.
fn with_kept_membership() -> Engine {
    let mut e = Engine::default();
    let before = e.session_arc();
    let s = e.session_mut();
    s.unplaced_takes.push(UnplacedTake::new("/rec/Vox_01.wav".into(), "refused".into(), Some(SourceId(3)), false).tagged(P));
    s.unplaced_takes.push("/rec/Old_01.wav (8.0 h of mono at 48 kHz)".into());
    s.unplaced_takes.push(UnplacedTake::new("/rec/Song_1.midijournal".into(), "refused".into(), None, false));
    s.placed_passes.push(Q);
    e.push_undo("Record", before);
    e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
    e
}

/// Save As Template writes no pending entry (tagged, legacy or untagged) and no placed mark.
#[test]
fn save_as_template_drops_kept_membership() {
    let dir = transit_test_support::TestDir::created("kept-template-drops");
    let mut e = with_kept_membership();
    let out = e.execute("session.save_template", &json!({"path": dir.join("Template").to_string_lossy()})).unwrap();
    let text = std::fs::read_to_string(out["path"].as_str().unwrap()).unwrap();
    assert!(!text.contains("unplaced_takes") && !text.contains("placed_passes") && !text.contains("\"pass\""), "{text}");
    let template = transit_model::Session::from_json(&text).unwrap();
    assert!(template.unplaced_takes.is_empty() && template.placed_passes.is_empty());
    assert_eq!(template.tracks.len(), 1, "the rest of the template is written as before");
}

/// The template rule works on the template's copy only: the open document, its history, its
/// revision and its modified state are as they were.
#[test]
fn template_export_leaves_source_document_and_history_unchanged() {
    let dir = transit_test_support::TestDir::created("kept-template-source");
    let mut e = with_kept_membership();
    let (text, unplaced, placed) = (e.session().to_json().unwrap(), e.session().unplaced_takes.clone(), e.session().placed_passes.clone());
    let (history, revision, dirty) = (e.undo_history(), e.revision, e.is_dirty());
    e.execute("session.save_template", &json!({"path": dir.join("Template").to_string_lossy()})).unwrap();
    assert_eq!(e.session().to_json().unwrap(), text, "the open document is unchanged");
    assert_eq!((&e.session().unplaced_takes, &e.session().placed_passes), (&unplaced, &placed));
    assert_eq!((e.undo_history(), e.revision, e.is_dirty()), (history, revision, dirty));
    assert!(e.undo() && e.undo(), "back through the history");
    assert_eq!((&e.session().unplaced_takes, &e.session().placed_passes), (&Vec::new(), &Vec::new()));
    assert!(e.redo());
    assert_eq!((&e.session().unplaced_takes, &e.session().placed_passes), (&unplaced, &placed), "the history step keeps its membership");
}

/// The entries of `s` tagged with `pass`.
fn tagged(s: &Session, pass: PassId) -> Vec<&UnplacedTake> {
    s.unplaced_takes.iter().filter(|u| u.pass() == Some(pass)).collect()
}

/// Identities are minted from injected values first, then at random (128 bits, as 32 digits);
/// retention refuses an identity any other folder under the root already names, in its
/// `kept-pass`, its `kept.json` or its `recovered-pass`, as a write failure: no folder is
/// published and the folder naming it is left as it was. A fresh identity is retained.
#[test]
fn pass_ids_are_collision_checked_at_retention() {
    let mut e = Engine::default();
    e.inject_pass_ids([P, Q]);
    assert_eq!((e.new_pass_id().unwrap(), e.new_pass_id().unwrap()), (P, Q));
    let (r1, r2) = (e.new_pass_id().unwrap(), e.new_pass_id().unwrap());
    assert!(r1 != r2 && ![P, Q].contains(&r1) && r1.to_string().len() == 32, "{r1} {r2}");

    let dir = transit_test_support::TestDir::created("kept-collision");
    let source = refused(&dir.join("source"), &dir.join("source-root"), Setup::new(P));
    let id = P.to_string();
    let manifest = std::fs::read(source.folder.join(KEPT_JSON)).unwrap();
    for (n, (file, bytes)) in [(KEPT_PASS, id.as_bytes()), (RECOVERED_PASS, id.as_bytes()), (KEPT_JSON, manifest.as_slice())].into_iter().enumerate()
    {
        let root = dir.join(format!("root-{n}"));
        let other = root.join("Other 1");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join(file), bytes).unwrap();
        let before = tree(&root);
        let r = Retention { kept: &source.kept, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: None };
        let err = retain_fixture(&root, source.e.session(), None, &source.plan, &r).unwrap_err().to_string();
        assert!(err.contains("names this recording's identity"), "{file}: {err}");
        assert_eq!(tree(&root), before, "{file}: nothing published, the other folder untouched");
    }
    // A complete folder for the identity (its marker and its manifest) is a duplicate.
    let root = dir.join("root-manifest");
    let copy = root.join("Other 1");
    std::fs::create_dir_all(&copy).unwrap();
    for f in [KEPT_PASS, KEPT_JSON] {
        std::fs::copy(source.folder.join(f), copy.join(f)).unwrap();
    }
    let before = tree(&root);
    let r = Retention { kept: &source.kept, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: None };
    let err = retain_fixture(&root, source.e.session(), None, &source.plan, &r).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(tree(&root), before);
    // Another identity is retained beside them, marker and manifest naming it.
    let other = KeptPass { pass: Q, ..source.kept.clone() };
    let r = Retention { kept: &other, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: None };
    let mut snapshot = source.e.session().clone();
    for entry in &mut snapshot.unplaced_takes {
        *entry = entry.clone().tagged(Q);
    }
    let kept = retain_fixture(&root, &snapshot, None, &source.plan, &r).unwrap();
    assert_eq!(std::fs::read_to_string(kept.join(KEPT_PASS)).unwrap(), Q.to_string());
    assert_eq!(discover(&root).get(Q).map(|f| f.complete.len()), Some(1));
}

/// Two passes whose takes share a file name (each session's `A_01.wav`) are two passes: the index
/// holds each by its identity, a document's tags offer only its own, and one pass's folder does
/// not validate as the other's.
#[test]
fn same_filename_different_passes_do_not_alias() {
    let dir = transit_test_support::TestDir::created("kept-same-filename");
    let root = dir.join("Autosave");
    let one = refused(&dir.join("One"), &root, Setup::new(P));
    let two = refused(&dir.join("Two"), &root, Setup::new(Q));
    let index = discover(&root);
    let (p, q) = (index.get(P).unwrap(), index.get(Q).unwrap());
    assert_eq!((p.complete.len(), q.complete.len(), p.interrupted.len() + q.interrupted.len()), (1, 1, 0));
    assert_eq!(p.complete[0].1.members[0].file, q.complete[0].1.members[0].file, "the same file name");
    assert_ne!(p.complete[0].0, q.complete[0].0);
    assert_eq!((standing(one.e.session(), P, &index), standing(one.e.session(), Q, &index)), (Standing::Offered, Standing::NotListed));
    assert_eq!((standing(two.e.session(), Q, &index), standing(two.e.session(), P, &index)), (Standing::Offered, Standing::NotListed));
    assert!(check::validate(&root, &two.folder, P, one.e.session()).is_err(), "Q's folder is not P's");
    assert_eq!(check::check_offer(&root, &index, two.e.session(), P).unwrap_err(), check::Refused::NotOffered(Standing::NotListed));
    assert!(check::check_offer(&root, &index, one.e.session(), P).is_ok());
}

/// An untitled session's tagged entries and placed marks survive Save and Save As, and the
/// reopened copy finds its pass in the kept index as the untitled session did.
#[test]
fn untitled_and_save_as_keep_pass_identity() {
    let dir = transit_test_support::TestDir::created("kept-untitled-save-as");
    let mut k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    k.e.session_mut().placed_passes.push(Q);
    let index = discover(&k.root);
    assert!(k.e.path.is_none());
    assert_eq!(standing(k.e.session(), P, &index), Standing::Offered);
    let entries =
        |s: &Session| tagged(s, P).into_iter().map(|u| (u.pass(), matches!(u, UnplacedTake::File { source: Some(_), .. }))).collect::<Vec<_>>();
    let expected = entries(k.e.session());
    assert_eq!(expected.len(), 3, "A, B and the journal");
    crate::io::save_session(&mut k.e, &dir.join("Song/Song.transit").to_string_lossy()).unwrap();
    let copy = dir.join("Copy/Copy.transit");
    k.e.execute("session.save_as", &json!({"path": copy.to_string_lossy()})).unwrap();
    let mut reopened = Engine::default();
    crate::io::open_session(&mut reopened, &copy.to_string_lossy()).unwrap();
    assert_eq!(entries(reopened.session()), expected);
    assert_eq!(reopened.session().placed_passes, [Q]);
    assert_eq!(standing(reopened.session(), P, &discover(&k.root)), Standing::Offered);
    assert_eq!(standing(reopened.session(), Q, &discover(&k.root)), Standing::Placed);
}

/// A folder in today's format (an autosave left by a crash, or a refused pass retained by today's
/// retention) is offered by `leftovers` as before and is no kept pass: the index does not hold it.
#[test]
fn a_folder_without_kept_json_is_offered_only_as_today() {
    let dir = transit_test_support::TestDir::created("kept-legacy-folder");
    let root = dir.join("Autosave");
    let journal = dir.join("Audio Files/Song_1.midijournal");
    let plan = Recording { midi_journal: Some(journal.clone()), count_in: Some(0), ..Recording::new(0) };
    write_journal(&journal, &plan, vec![transit_model::TrackId(1)], &note(transit_model::TrackId(1)));
    let e = Engine::default();
    let retained = autosave::retain(&root, e.session(), None, &plan).unwrap();
    let w = autosave::Autosaver::new(root.clone());
    w.write(e.session_arc(), None, None);
    drop(w);
    let left = autosave::leftovers(&root);
    assert_eq!(left.len(), 2, "both offered");
    let offered = left.iter().find(|l| l.dir == retained).unwrap();
    assert!(offered.recording && offered.midi_journal.as_deref() == Some(retained.join("Song_1.midijournal").as_path()));
    assert!(left.iter().all(|l| !is_new_format(&l.dir)));
    let index = discover(&root);
    assert_eq!((index.passes().count(), index.damaged.len()), (0, 0));
    assert!(autosave::midi_journal_usable(offered), "today's recovery still trusts its journal");
}

/// The files of a kept folder's snapshot, as `Autosave` writes them, without a manifest: what a
/// crash after the marker leaves (an interrupted retention), in a new folder under `root`.
fn interrupted(root: &Path, name: &str, pass: PassId, snapshot: bool) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lock"), b"").unwrap();
    std::fs::write(dir.join(KEPT_PASS), pass.to_string()).unwrap();
    if snapshot {
        std::fs::write(dir.join("session.transit"), Session::default().to_json().unwrap()).unwrap();
        let journal = dir.join("Song_1.midijournal");
        let plan = Recording { midi_journal: Some(journal.clone()), count_in: Some(0), ..Recording::new(0) };
        write_journal(&journal, &plan, vec![transit_model::TrackId(1)], &note(transit_model::TrackId(1)));
        std::fs::write(dir.join("recording.json"), serde_json::to_string(&plan).unwrap()).unwrap();
    }
    dir
}

/// An interrupted retention (a marker, no manifest) is never offered as a leftover, recovered or
/// cleaned up, even with no snapshot at all; its pass is unavailable. The same recovery identity
/// (its crash folder's `recovered-pass`) completes the retention with the same identity, leaving
/// the interrupted folder; an unrelated folder naming the identity is a collision, and a complete
/// folder for it is never duplicated.
#[test]
fn interrupted_retention_never_enters_destructive_legacy_cleanup() {
    let dir = transit_test_support::TestDir::created("kept-interrupted");
    let root = dir.join("Autosave");
    let with = interrupted(&root, "Song 1-1", P, true);
    let bare = interrupted(&root, "Song 1-2", P, false);
    let manifest_only = root.join("Song 1-3");
    std::fs::create_dir_all(&manifest_only).unwrap();
    std::fs::write(manifest_only.join(KEPT_JSON), b"{\"pass\":").unwrap();
    let before = tree(&root);
    assert!(autosave::leftovers(&root).is_empty(), "never offered as an autosave");
    assert_eq!(tree(&root), before, "nothing cleaned up, the empty one included");
    let left = autosave::Leftover {
        dir: with.clone(),
        name: "Song".into(),
        origin: None,
        saved: std::time::SystemTime::UNIX_EPOCH,
        recording: true,
        midi_journal: Some(with.join("Song_1.midijournal")),
        midi_placed: false,
        pass_id: None,
    };
    assert!(autosave::recover(&mut Engine::default(), &left).is_err(), "never recovered as an autosave");
    assert_eq!(tree(&root), before, "its journal untouched");
    let index = discover(&root);
    assert_eq!(index.get(P).map(|f| (f.complete.len(), f.interrupted.len())), Some((0, 2)));
    assert_eq!(index.damaged, std::slice::from_ref(&manifest_only));
    let mut s = Session::default();
    s.unplaced_takes.push(UnplacedTake::new("/rec/A_01.wav".into(), "refused".into(), Some(SourceId(3)), false).tagged(P));
    assert_eq!(standing(&s, P, &index), Standing::Unavailable);

    // The same recovery completes it: its crash folder names the identity, which is no collision.
    let k = refused(&dir.join("Takes"), &dir.join("Elsewhere"), Setup::new(P));
    let crash = root.join("Song 1-4");
    std::fs::create_dir_all(&crash).unwrap();
    write_recovered_pass(&crash, P).unwrap();
    write_recovered_pass(&crash, Q).unwrap();
    assert_eq!(recovered_pass(&crash), Readout::Found(P), "an identity already there stays");
    let resume = |crash| Retention { kept: &k.kept, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: Some(crash) };
    let complete = retain_fixture(&root, k.e.session(), None, &k.plan, &resume(&crash)).unwrap();
    let index = discover(&root);
    assert_eq!(index.get(P).map(|f| (f.complete.len(), f.interrupted.len())), Some((1, 2)), "the interrupted folders are left");
    assert_eq!(index.get(P).unwrap().complete[0].0, complete);
    assert!(with.join("Song_1.midijournal").is_file() && bare.join(KEPT_PASS).is_file());
    assert_eq!(standing(k.e.session(), P, &index), Standing::Offered);
    let before = tree(&root);
    let again = retain_fixture(&root, k.e.session(), None, &k.plan, &resume(&crash)).unwrap_err().to_string();
    assert!(again.contains("already exists"), "{again}");
    assert_eq!(tree(&root), before, "never a duplicate");

    // Without the recovery identity an interrupted folder of it collides; with another crash
    // folder's, a folder whose `recovered-pass` names it does.
    let collides = |root: &Path, r: &Retention<'_>| {
        let before = tree(root);
        let err = retain_fixture(root, k.e.session(), None, &k.plan, r).unwrap_err().to_string();
        assert!(err.contains("names this recording's identity"), "{err}");
        assert_eq!(tree(root), before, "nothing published or touched");
    };
    let other = dir.join("Other");
    interrupted(&other, "Song 1-1", P, true);
    collides(&other, &Retention { kept: &k.kept, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: None });
    let third = dir.join("Third");
    let unrelated = third.join("Song 1-1");
    let mine = third.join("Song 1-2");
    std::fs::create_dir_all(&unrelated).unwrap();
    std::fs::create_dir_all(&mine).unwrap();
    write_recovered_pass(&unrelated, P).unwrap();
    write_recovered_pass(&mine, P).unwrap();
    collides(&third, &resume(&mine));
}

/// A retention that says it resumes a recovery must prove that recovery's identity: its crash
/// folder's `recovered-pass` names the pass. Without one, with one that cannot be read, or with
/// another identity, an interrupted retention of the pass is a collision and nothing is published
/// or touched; with it, the retention completes.
#[test]
fn a_resume_without_its_recovered_identity_is_refused() {
    let dir = transit_test_support::TestDir::created("kept-resume-identity");
    let k = refused(&dir.join("Takes"), &dir.join("Elsewhere"), Setup::new(P));
    let root = dir.join("Autosave");
    interrupted(&root, "Song 1-1", P, true);
    let crash = root.join("Song 1-2");
    std::fs::create_dir_all(&crash).unwrap();
    let r = Retention { kept: &k.kept, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: Some(&crash) };
    let q = Q.to_string();
    for (what, marker) in [("none", None), ("malformed", Some(b"not an identity".as_slice())), ("another identity", Some(q.as_bytes()))] {
        if let Some(bytes) = marker {
            std::fs::write(crash.join(RECOVERED_PASS), bytes).unwrap();
        }
        let before = tree(&root);
        let err = retain_fixture(&root, k.e.session(), None, &k.plan, &r).unwrap_err().to_string();
        assert!(err.contains(RECOVERED_PASS) || err.contains("names this recording's identity"), "{what}: {err}");
        assert_eq!(tree(&root), before, "{what}: nothing published or touched");
    }
    std::fs::write(crash.join(RECOVERED_PASS), P.to_string()).unwrap();
    let kept = retain_fixture(&root, k.e.session(), None, &k.plan, &r).unwrap();
    assert_eq!(discover(&root).get(P).map(|f| (f.complete.len(), f.interrupted.len())), Some((1, 1)));
    assert_eq!(discover(&root).get(P).unwrap().complete[0].0, kept);
}

/// Opening a kept folder's snapshot repairs no take file, reads or deletes no journal, places no
/// pass and places nothing kept on open: a legacy entry that asks to be retried and an untagged
/// one stay pending with the pass's own. The folder stays. Independently, an ordinary open never
/// places a tagged entry, even one that says to retry.
#[test]
fn open_retained_neither_repairs_nor_places_recordings() {
    let dir = transit_test_support::TestDir::created("kept-open-retained");
    let root = dir.join("Autosave");
    let mut k = refused(&dir.join("Takes"), &dir.join("First"), Setup::new(P));
    let older = dir.join("Takes/Audio Files/Old_01.wav");
    let untagged = dir.join("Takes/Audio Files/Retry_01.wav");
    write_take(&older, FRAMES);
    write_take(&untagged, FRAMES);
    let s = k.e.session_mut();
    s.unplaced_takes.push(format!("{} (0.00 h of mono at 48 kHz)", older.display()).into());
    s.unplaced_takes.push(UnplacedTake::new(untagged.display().to_string(), "refused".into(), None, true));
    let r = Retention { kept: &k.kept, kept_at: KEPT_AT, midi_stop: Some(FRAMES), end: Some(FRAMES), resume: None };
    let folder = retain_fixture(&root, k.e.session(), None, &k.plan, &r).unwrap();
    // A take whose header covers less than its audio, as a crash leaves it: recovery would repair it.
    let take = k.plan.takes[0].path.clone();
    let stale = [transit_audio_io::wav_float_header(1, 48_000, 100).unwrap(), vec![0u8; 480 * 4]].concat();
    std::fs::write(&take, &stale).unwrap();
    let (before, takes_before) = (tree(&root), tree(&dir.join("Takes")));
    let pending = k.e.session().unplaced_takes.clone();

    let mut e = Engine::default();
    open_retained(&mut e, &folder).unwrap();
    assert_eq!(tree(&root), before, "the folder, its journal and its snapshot are left as they were");
    assert_eq!(tree(&dir.join("Takes")), takes_before, "no take file repaired, no journal touched");
    assert!(e.session().tracks.iter().all(|t| t.clips().is_empty()), "nothing placed");
    assert_eq!(e.session().tracks.len(), 2, "no track added");
    let shown = |u: &[UnplacedTake]| u.iter().map(|x| (x.pass(), x.retry_on_open())).collect::<Vec<_>>();
    assert_eq!(shown(&e.session().unplaced_takes), shown(&pending), "every entry still pending");
    assert_eq!(e.session().unplaced_takes.len(), 5);
    assert!(e.path.is_none(), "an untitled session's snapshot opens untitled");
    assert_eq!(standing(e.session(), P, &discover(&root)), Standing::Offered);

    // An ordinary open places a retried entry, but never one tagged as a member of a pass.
    for tag in [Some(P), None] {
        let mut s = Session::default();
        let entry = UnplacedTake::File {
            path: untagged.display().to_string(),
            reason: "refused".into(),
            source: None,
            retry_on_open: true,
            pass: tag,
            member: None,
            track: None,
            capture: None,
            audio: None,
        };
        assert!(entry.retry_on_open());
        s.unplaced_takes.push(entry);
        let file = dir.join(format!("Open {}/Song.transit", tag.is_some()));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, s.to_json().unwrap()).unwrap();
        let mut opened = Engine::default();
        crate::io::open_session(&mut opened, &file.to_string_lossy()).unwrap();
        let placed = opened.session().tracks.len();
        assert_eq!((placed, opened.session().unplaced_takes.len()), if tag.is_some() { (0, 1) } else { (1, 0) }, "tagged {tag:?}");
    }
}

/// A refusal with an identity tags every entry it lists (sources, unreadable files, the journal),
/// none retried on open, and says what each captured take became.
#[test]
fn a_refusal_tags_what_it_lists_and_the_manifest_accounts_for_every_take() {
    let dir = transit_test_support::TestDir::created("kept-refusal-tags");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup { extra: Extra::Undecodable, ..Setup::new(P) });
    let s = k.e.session();
    let tags: Vec<(Option<PassId>, bool)> = s.unplaced_takes.iter().map(|u| (u.pass(), u.retry_on_open())).collect();
    assert_eq!(tags, vec![(Some(P), false); 4], "A, B, C and the journal");
    assert_eq!((k.kept.sources.len(), k.kept.unresolved.len(), k.kept.journal.as_deref()), (2, 1, Some(k.journal.as_path())));
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(k.folder.join(KEPT_JSON)).unwrap()).unwrap();
    let outcomes: Vec<_> = manifest.members.iter().map(|m| (m.file.as_str(), m.name.as_str(), matches!(m.outcome, Outcome::Source { .. }))).collect();
    assert_eq!(outcomes, [("A_01.wav", "A", true), ("B_01.wav", "", true), ("C_01.wav", "C", false)]);
    assert_eq!(manifest.members[2].outcome, Outcome::Unresolved);
    assert_eq!((manifest.journal.as_deref(), manifest.journal_complete, manifest.kept_at), (Some("Song_1.midijournal"), true, KEPT_AT));
    assert_eq!(manifest.midi_tracks, [NamedTrack { track: k.m, name: "M".into() }]);
    assert_eq!(manifest.formats.iter().map(|f| f.track).collect::<Vec<_>>(), [k.a, manifest.members[2].track]);
}
