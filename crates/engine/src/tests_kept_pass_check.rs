//! The non-destructive checks of a kept pass (ADR 0039 amendment, A.4): complete membership,
//! availability, the folder's own files before any filtering, and the dependency check. Every
//! check is shown to change, write and delete nothing.

use super::fixture::{Extra, Setup, note, refused, tree, write_journal};
use super::*;
use crate::kept_pass::check::{Damage, Refused, Standing, check_offer, standing, validate};
use crate::kept_pass::deps::dependencies;
use transit_model::UnplacedTake;

/// A save relocates the pass's in-memory takes into the session's folder: each member still
/// resolves to the same source, its entry follows the file and keeps its tag, and the pass still
/// validates and is offered.
#[test]
fn save_relocation_keeps_audio_retryable() {
    let dir = transit_test_support::TestDir::created("kept-save-relocation");
    let mut k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let index = discover(&k.root);
    let ids = |s: &Session| {
        tagged(s, P).into_iter().filter_map(|u| if let UnplacedTake::File { source, .. } = u { *source } else { None }).collect::<Vec<_>>()
    };
    let before = ids(k.e.session());
    let manifest = index.get(P).unwrap().complete[0].1.clone();
    let members: Vec<SourceId> =
        manifest.members.iter().filter_map(|m| if let Outcome::Source { id, .. } = m.outcome { Some(id) } else { None }).collect();
    assert_eq!(before, members);
    check_offer(&k.root, &index, k.e.session(), P).unwrap();
    let song = dir.join("Song/Song.transit");
    crate::io::save_session(&mut k.e, &song.to_string_lossy()).unwrap();
    let s = k.e.session();
    assert_eq!(ids(s), members, "the same sources");
    for id in &members {
        let entry = tagged(s, P).into_iter().find(|u| matches!(u, UnplacedTake::File { source: Some(x), .. } if x == id)).unwrap();
        let UnplacedTake::File { path, .. } = entry else { panic!("a structured entry") };
        assert!(Path::new(path).starts_with(dir.join("Song/Audio Files")) || path.starts_with("Audio Files/"), "{path}");
        assert_eq!(s.source(*id).unwrap().path, *path, "the entry follows its source");
    }
    assert_eq!(standing(s, P, &index), Standing::Offered);
    let valid = check_offer(&k.root, &index, s, P).unwrap();
    assert_eq!((valid.events.len(), valid.manifest.members.len()), (2, 2));
}

/// The entries of `s` tagged with `pass`.
fn tagged(s: &Session, pass: PassId) -> Vec<&UnplacedTake> {
    s.unplaced_takes.iter().filter(|u| u.pass() == Some(pass)).collect()
}

/// Offered only when the document's entries tagged with the pass are exactly the manifest's
/// source members and its journal: one more, one fewer, a duplicate, another source, or a
/// source-less entry in place of the journal's, and the pass is not listed; nothing changes.
#[test]
fn tagged_members_and_manifest_must_match_completely() {
    let dir = transit_test_support::TestDir::created("kept-complete-membership");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let index = discover(&k.root);
    let s = k.e.session();
    assert_eq!(standing(s, P, &index), Standing::Offered);
    let position = |s: &Session, journal: bool| {
        s.unplaced_takes.iter().position(|u| matches!(u, UnplacedTake::File { source, .. } if source.is_none() == journal)).unwrap()
    };
    let entry = |path: &str, source: Option<SourceId>| UnplacedTake::new(path.into(), "refused".into(), source, false).tagged(P);
    type Change = Box<dyn Fn(&mut Session)>;
    let changes: Vec<(&str, Change)> = vec![
        ("one more", Box::new(move |s: &mut Session| s.unplaced_takes.push(entry("/rec/Extra_01.wav", Some(SourceId(999)))))),
        ("an extra source-less entry", Box::new(move |s: &mut Session| s.unplaced_takes.push(entry("/rec/Unread_01.wav", None)))),
        ("no journal entry", Box::new(move |s: &mut Session| drop(s.unplaced_takes.remove(position(s, true))))),
        ("no entry for A", Box::new(move |s: &mut Session| drop(s.unplaced_takes.remove(position(s, false))))),
        (
            "a source-less audio entry in place of the journal's",
            Box::new(move |s: &mut Session| {
                let at = position(s, true);
                s.unplaced_takes[at] = entry("/rec/Unread_01.wav", None);
            }),
        ),
        (
            "a duplicate of A's",
            Box::new(move |s: &mut Session| {
                let a = s.unplaced_takes[position(s, false)].clone();
                s.unplaced_takes.push(a);
            }),
        ),
        (
            "another source in place of A's",
            Box::new(move |s: &mut Session| {
                let at = position(s, false);
                s.unplaced_takes[at] = entry("/rec/A_01.wav", Some(SourceId(999)));
            }),
        ),
    ];
    let folder = tree(&k.root);
    for (what, change) in changes {
        let mut changed = s.clone();
        change(&mut changed);
        let text = changed.to_json().unwrap();
        assert_eq!(standing(&changed, P, &index), Standing::NotListed, "{what}");
        assert_eq!(check_offer(&k.root, &index, &changed, P).unwrap_err(), Refused::NotOffered(Standing::NotListed), "{what}");
        assert_eq!(changed.to_json().unwrap(), text, "{what}: the document unchanged");
    }
    assert_eq!(tree(&k.root), folder, "nothing written or deleted");
}

/// A pass whose manifest says a take could not be read or produced nothing, whose journal was cut
/// off, or whose take played from its file is gone, is unavailable, never offered in parts; a
/// pass whose audio membership an undone Record step took away is not listed. Nothing changes.
#[test]
fn incomplete_membership_is_not_offered() {
    let dir = transit_test_support::TestDir::created("kept-incomplete");
    let unavailable = |n: usize, setup: Setup| {
        let k = refused(&dir.join(format!("Takes {n}")), &dir.join(format!("Autosave {n}")), setup);
        let (index, before) = (discover(&k.root), tree(&k.root));
        assert_eq!(standing(k.e.session(), P, &index), Standing::Unavailable, "case {n}");
        assert_eq!(check_offer(&k.root, &index, k.e.session(), P).unwrap_err(), Refused::NotOffered(Standing::Unavailable), "case {n}");
        assert!(validate(&k.root, &k.folder, P, k.e.session()).is_err(), "case {n}");
        assert_eq!(tree(&k.root), before, "case {n}: nothing written or deleted");
        k
    };
    unavailable(1, Setup { extra: Extra::Undecodable, ..Setup::new(P) });
    let absent = unavailable(2, Setup { extra: Extra::Empty, ..Setup::new(P) });
    let manifest = discover(&absent.root).get(P).unwrap().complete[0].1.clone();
    assert_eq!(manifest.members.iter().map(|m| m.outcome == Outcome::Absent).collect::<Vec<_>>(), [false, false, true]);
    let cut = unavailable(3, Setup { truncated: true, ..Setup::new(P) });
    assert!(!discover(&cut.root).get(P).unwrap().complete[0].1.journal_complete);

    // Played from its file: offered while the file is there, unavailable once it is gone.
    let k = refused(&dir.join("Takes 4"), &dir.join("Autosave 4"), Setup { disk: true, ..Setup::new(P) });
    let index = discover(&k.root);
    let manifest = &index.get(P).unwrap().complete[0].1;
    assert!(manifest.members.iter().all(|m| matches!(m.outcome, Outcome::Source { disk: true, .. })), "{manifest:?}");
    check_offer(&k.root, &index, k.e.session(), P).unwrap();
    std::fs::remove_file(&k.plan.takes[0].path).unwrap();
    let before = tree(&k.root);
    let Err(Refused::Damaged(Damage(why))) = check_offer(&k.root, &index, k.e.session(), P) else { panic!("refused as damaged") };
    assert!(why.contains("A_01.wav"), "{why}");
    assert_eq!(tree(&k.root), before);

    // Undoing the Record step takes the audio entries away; the journal's stays (#192).
    let mut k = refused(&dir.join("Takes 5"), &dir.join("Autosave 5"), Setup::new(P));
    let index = discover(&k.root);
    assert!(k.e.undo());
    assert_eq!(tagged(k.e.session(), P).len(), 1, "the journal's entry");
    assert_eq!(standing(k.e.session(), P, &index), Standing::NotListed);
}

/// The kept folder's files, one at a time made untrustworthy (missing, malformed, naming another
/// pass, a link or a folder elsewhere, a journal named with a path, a raw record `events` would
/// drop, an offset that overflows, a length that differs, a cut-off journal, a header that
/// disagrees): every case is refused as damage, reads nothing outside the folder, writes and
/// deletes nothing, and leaves the document as it was. The dependency check deletes nothing either.
#[test]
fn untrusted_or_truncated_kept_journal_changes_nothing() {
    let dir = transit_test_support::TestDir::created("kept-untrusted");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder, s) = (&k.root, &k.folder, k.e.session());
    let pristine = tree(folder);
    let text = s.to_json().unwrap();
    let journal = folder.join("Song_1.midijournal");
    // A journal outside the folder that a hostile name might reach: never read, never touched.
    let victim = root.join("Song_1.midijournal");
    std::fs::copy(&journal, &victim).unwrap();
    let victim_bytes = std::fs::read(&victim).unwrap();
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(folder.join(KEPT_JSON)).unwrap()).unwrap();
    let write_manifest = |m: &Manifest| std::fs::write(folder.join(KEPT_JSON), serde_json::to_vec_pretty(m).unwrap()).unwrap();
    let with_journal = |records: &[crate::midi_journal::Record], plan: &Recording, tail: &[u8]| {
        write_journal(&journal, plan, vec![k.m], records);
        let mut bytes = std::fs::read(&journal).unwrap();
        bytes.extend_from_slice(tail);
        std::fs::write(&journal, &bytes).unwrap();
        write_manifest(&Manifest { journal_len: bytes.len() as u64, ..manifest.clone() });
    };
    let plan_text = std::fs::read_to_string(folder.join("recording.json")).unwrap();
    let plan: Recording = serde_json::from_str(&plan_text).unwrap();
    let mut outside = note(k.m);
    outside[1].track = transit_model::TrackId(999);
    let mut overflow = note(k.m);
    overflow[1].frame = u64::MAX;
    type Case<'a> = (&'static str, &'static str, Box<dyn Fn() + 'a>);
    let cases: Vec<Case<'_>> = vec![
        ("kept-pass missing", "kept-pass", Box::new(|| std::fs::remove_file(folder.join(KEPT_PASS)).unwrap())),
        ("kept-pass malformed", "kept-pass", Box::new(|| std::fs::write(folder.join(KEPT_PASS), b"not an identity").unwrap())),
        ("kept-pass names another pass", "kept-pass", Box::new(|| std::fs::write(folder.join(KEPT_PASS), Q.to_string()).unwrap())),
        ("kept.json missing", "kept.json", Box::new(|| std::fs::remove_file(folder.join(KEPT_JSON)).unwrap())),
        ("kept.json malformed", "kept.json", Box::new(|| std::fs::write(folder.join(KEPT_JSON), b"{\"pass\": ").unwrap())),
        ("kept.json names another pass", "kept.json", Box::new(|| write_manifest(&Manifest { pass: Q, ..manifest.clone() }))),
        ("recording.json missing", "recording.json", Box::new(|| std::fs::remove_file(folder.join("recording.json")).unwrap())),
        ("recording.json malformed", "recording.json", Box::new(|| std::fs::write(folder.join("recording.json"), b"[1, 2").unwrap())),
        (
            "the plan's takes are not the members",
            "members",
            Box::new(|| std::fs::write(folder.join("recording.json"), plan_text.replace("A_01.wav", "Z_01.wav")).unwrap()),
        ),
        (
            "a journal named with a path",
            "journal file name",
            Box::new(|| write_manifest(&Manifest { journal: Some("../Song_1.midijournal".into()), ..manifest.clone() })),
        ),
        (
            "a journal named with an absolute path",
            "journal file name",
            Box::new(|| write_manifest(&Manifest { journal: Some(victim.to_string_lossy().into_owned()), ..manifest.clone() })),
        ),
        (
            "a journal named without its extension",
            "journal file name",
            Box::new(|| write_manifest(&Manifest { journal: Some("recording.json".into()), ..manifest.clone() })),
        ),
        ("a journal that is not in the folder", "not a file", Box::new(|| std::fs::remove_file(&journal).unwrap())),
        ("a record on a track the header does not name", "does not name", Box::new(|| with_journal(&outside, &plan, b""))),
        ("an offset that overflows", "overflows", Box::new(|| with_journal(&overflow, &plan, b""))),
        ("a length that differs", "bytes", Box::new(|| write_manifest(&Manifest { journal_len: manifest.journal_len + 1, ..manifest.clone() }))),
        ("a cut-off journal", "cut off", Box::new(|| with_journal(&note(k.m), &plan, b"{\"frame\":4100,\"tra"))),
        ("a journal kept as cut off", "cut off", Box::new(|| write_manifest(&Manifest { journal_complete: false, ..manifest.clone() }))),
        ("the tracks are not the manifest's", "tracks", Box::new(|| write_manifest(&Manifest { midi_tracks: Vec::new(), ..manifest.clone() }))),
        (
            "a header from another start",
            "header",
            Box::new(|| {
                std::fs::write(folder.join("recording.json"), serde_json::to_string(&Recording { start: 96_000, ..plan.clone() }).unwrap()).unwrap()
            }),
        ),
        ("a journal without a count-in", "header", Box::new(|| with_journal(&note(k.m), &Recording { count_in: None, ..plan.clone() }, b""))),
        ("kept at another rate", "Hz", Box::new(|| write_manifest(&Manifest { session_rate: 44_100, ..manifest.clone() }))),
        ("no end", "end", Box::new(|| write_manifest(&Manifest { end: None, ..manifest.clone() }))),
        ("no Stop for the held notes", "Stop", Box::new(|| write_manifest(&Manifest { midi_stop: None, ..manifest.clone() }))),
    ];
    let restore = || {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.path().is_file() {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }
        for (path, bytes) in &pristine {
            if let Some(bytes) = bytes {
                std::fs::write(path, bytes).unwrap();
            }
        }
        assert_eq!(tree(folder), pristine);
    };
    let index = discover(root);
    validate(root, folder, P, s).unwrap();
    for (what, why, case) in &cases {
        restore();
        case();
        let damaged = tree(folder);
        let Err(Damage(detail)) = validate(root, folder, P, s) else { panic!("{what}: refused") };
        assert!(detail.contains(why), "{what}: {detail}");
        assert_eq!(tree(folder), damaged, "{what}: nothing written or deleted");
        assert_eq!(std::fs::read(&victim).unwrap(), victim_bytes, "{what}: nothing outside the folder touched");
        assert_eq!(s.to_json().unwrap(), text, "{what}: the document unchanged");
        assert_ne!(check_offer(root, &index, s, P).map(|_| ()), Ok(()), "{what}");
    }
    restore();
    // The origin is never read by the checks: a hostile one changes nothing.
    std::fs::write(folder.join("origin"), victim.to_string_lossy().as_bytes()).unwrap();
    validate(root, folder, P, s).unwrap();
    // A folder that is not directly in the root, or not this pass's folder, is never read.
    let nested = folder.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    for f in [KEPT_PASS, KEPT_JSON, "recording.json", "Song_1.midijournal"] {
        std::fs::copy(folder.join(f), nested.join(f)).unwrap();
    }
    assert!(validate(root, &nested, P, s).unwrap_err().0.contains("directly"));
    assert!(validate(&dir.join("Takes"), folder, P, s).unwrap_err().0.contains("directly"));
    #[cfg(unix)]
    {
        let link = root.join("Linked");
        std::os::unix::fs::symlink(folder, &link).unwrap();
        assert!(validate(root, &link, P, s).unwrap_err().0.contains("directly"));
    }
    // The deletion path: the document holds the pass, so its folder is held, and left.
    let before = tree(root);
    assert!(!k.e.kept_dependencies(root, folder).is_empty());
    assert_eq!(tree(root), before, "the check deletes nothing");
}

/// The dependency check holds a folder for every kind of reference, in the open document, its
/// history and every other snapshot under the root, and when it cannot tell; nothing else holds
/// it, and it never deletes anything.
#[test]
fn the_dependency_check_holds_a_folder_for_every_reference_kind() {
    let dir = transit_test_support::TestDir::created("kept-dependencies");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder) = (&k.root, &k.folder);
    let inside = folder.join("Audio Files/A_01 1.wav");
    let gone = folder.join("Audio Files/gone.wav");
    let free = Session::default();
    let held = |docs: &[&Session], links: Option<&Path>| !dependencies(root, folder, docs, links).is_empty();
    assert!(!held(&[&free], None), "nothing holds it: its own snapshot does not");
    let doc = |change: &dyn Fn(&mut Session)| {
        let mut s = Session::default();
        change(&mut s);
        s
    };
    let frozen = |path: &str, continuation: &str| {
        let (path, continuation) = (path.to_string(), continuation.to_string());
        doc(&move |s: &mut Session| {
            let t = s.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
            let mut insert = transit_model::Insert::new("texture");
            insert.frozen_recording =
                Some(transit_model::FrozenRecording { path: path.clone(), continuation: continuation.clone(), ..Default::default() });
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(insert);
        })
    };
    let shown = inside.to_string_lossy().into_owned();
    let cases: Vec<(&str, Session)> = vec![
        ("a tagged entry", doc(&|s| s.unplaced_takes.push(UnplacedTake::new("/elsewhere/A.wav".into(), "r".into(), None, false).tagged(P)))),
        ("the placed mark", doc(&|s| s.placed_passes.push(P))),
        (
            "a source",
            doc(&|s| {
                let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4]] };
                crate::io::add_source(s, "A", buf, Some(&shown), transit_audio_io::FileFormat::Wav);
            }),
        ),
        ("a frozen recording's audio", frozen(&shown, "")),
        ("a frozen recording's continuation", frozen("", &gone.to_string_lossy())),
        ("a source-less pending file", doc(&|s| s.unplaced_takes.push(UnplacedTake::new(gone.display().to_string(), "r".into(), None, false)))),
        ("a legacy entry", doc(&|s| s.unplaced_takes.push(format!("{} (1.0 h of mono at 48 kHz)", gone.display()).into()))),
        ("a legacy entry that cannot be resolved", doc(&|s| s.unplaced_takes.push("Audio Files/Old_01.wav (1.0 h of mono at 48 kHz)".into()))),
        (
            "a path that cannot be resolved",
            doc(&|s| s.unplaced_takes.push(UnplacedTake::new("Audio Files/Old_01.wav".into(), "r".into(), None, false))),
        ),
    ];
    for (what, s) in &cases {
        assert!(held(&[&free, s], None), "{what}, in the history");
        assert!(held(&[s], None), "{what}, in the open document");
    }
    let mut e = Engine::default();
    let before = e.session_arc();
    e.session_mut().placed_passes.push(P);
    e.push_undo("Place", before);
    assert!(e.undo());
    assert!(!e.kept_dependencies(root, folder).is_empty(), "a redo step holds it");

    // Another snapshot under the root: its sources, its plan, or a snapshot that cannot be read.
    let other = root.join("Song 2");
    std::fs::create_dir_all(&other).unwrap();
    let snapshot = |s: &Session| std::fs::write(other.join("session.transit"), s.to_json().unwrap()).unwrap();
    snapshot(&cases[2].1);
    assert!(held(&[&free], None), "a snapshot's source");
    snapshot(&frozen(&gone.to_string_lossy(), ""));
    assert!(held(&[&free], None), "a snapshot's frozen recording");
    snapshot(&free);
    assert!(!held(&[&free], None));
    let plan = Recording { takes: vec![crate::io::Take { track: k.a, path: gone.clone(), channels: 1 }], ..Recording::new(0) };
    std::fs::write(other.join("recording.json"), serde_json::to_string(&plan).unwrap()).unwrap();
    assert!(held(&[&free], None), "a plan's take");
    std::fs::write(
        other.join("recording.json"),
        serde_json::to_string(&Recording { midi_journal: Some(folder.join("Song_1.midijournal")), ..Recording::new(0) }).unwrap(),
    )
    .unwrap();
    assert!(held(&[&free], None), "a plan's journal");
    std::fs::remove_file(other.join("recording.json")).unwrap();
    std::fs::write(other.join("session.transit"), b"{").unwrap();
    assert!(held(&[&free], None), "a snapshot that cannot be read");
    std::fs::remove_dir_all(&other).unwrap();
    std::fs::write(folder.join(KEPT_PASS), b"damaged").unwrap();
    assert!(held(&[&free], None), "a marker that cannot be read");
    assert!(folder.is_dir(), "never deleted");
}
