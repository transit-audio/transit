//! The dependency check's file system answers (ADR 0039 amendment, A.4): only "not found" proves
//! absence, every other failure holds the folder, and a path resolves through the file system
//! (links first) before anything is folded. Failures and links are injected through the check's
//! file system seam, so these run anywhere; the real-link case runs where links need no
//! privilege.

use super::fixture::{Setup, refused, tree};
use super::*;
use crate::io::Take;
use crate::kept_pass::deps::{Dependency, Disk, Probe, dependencies_with};
use std::io::ErrorKind;

/// A file system call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Canonicalize,
    IsDir,
    Read,
    ReadDir,
}

/// The disk, except that the calls named in `faults` fail with the error given.
struct Faulty {
    faults: Vec<(Op, PathBuf, ErrorKind)>,
}

impl Faulty {
    fn new(faults: &[(Op, &Path, ErrorKind)]) -> Faulty {
        Faulty { faults: faults.iter().map(|(op, path, kind)| (*op, path.to_path_buf(), *kind)).collect() }
    }

    fn fault(&self, op: Op, path: &Path) -> std::io::Result<()> {
        match self.faults.iter().find(|(o, p, _)| *o == op && p == path) {
            Some((_, _, kind)) => Err(std::io::Error::from(*kind)),
            None => Ok(()),
        }
    }
}

impl Probe for Faulty {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        self.fault(Op::Canonicalize, path)?;
        Disk.canonicalize(path)
    }

    fn is_dir(&self, path: &Path) -> std::io::Result<bool> {
        self.fault(Op::IsDir, path)?;
        Disk.is_dir(path)
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        self.fault(Op::Read, path)?;
        Disk.read_to_string(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<std::io::Result<PathBuf>>> {
        self.fault(Op::ReadDir, path)?;
        Disk.read_dir(path)
    }
}

/// A recording plan naming one take at `path`.
fn plan_naming(track: transit_model::TrackId, path: &Path) -> String {
    serde_json::to_string(&Recording { takes: vec![Take { track, path: path.to_path_buf(), channels: 1 }], ..Recording::new(0) }).unwrap()
}

/// Every failure of the file system but "not found" holds the folder as an unknown, for each
/// thing the check reads: the root's listing, the folder itself, another snapshot's folder (its
/// kind and its canonical path), its snapshot, its origin, its plan, and a stored path or a folder
/// on its way. The same calls answering "not found" prove absence and hold nothing. And the
/// counterexample: a snapshot that refers into the folder but whose files cannot be read still
/// holds it.
#[test]
fn unknown_file_system_state_holds_the_folder() {
    let dir = transit_test_support::TestDir::created("kept-deps-unknown");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder) = (&k.root, &k.folder);
    let other = root.join("Song 2");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("session.transit"), Session::default().to_json().unwrap()).unwrap();
    std::fs::write(other.join("origin"), dir.join("Song/Song.transit").to_string_lossy().as_bytes()).unwrap();
    std::fs::write(other.join("recording.json"), plan_naming(k.a, &dir.join("Takes/Audio Files/A_01.wav"))).unwrap();
    let elsewhere = dir.join("Elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let source = elsewhere.join("Gone.wav");
    let mut open = Session::default();
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4]] };
    crate::io::add_source(&mut open, "Gone", buf, Some(&source.to_string_lossy()), transit_audio_io::FileFormat::Wav);
    let check = |faults: &[(Op, &Path, ErrorKind)]| dependencies_with(&Faulty::new(faults), root, folder, &[&open], None);
    assert_eq!(check(&[]), [], "nothing refers to the folder");

    let (snapshot, origin, plan) = (other.join("session.transit"), other.join("origin"), other.join("recording.json"));
    let calls: [(Op, &Path); 9] = [
        (Op::ReadDir, root.as_path()),
        (Op::Canonicalize, folder.as_path()),
        (Op::IsDir, &other),
        (Op::Canonicalize, &other),
        (Op::Read, &snapshot),
        (Op::Read, &origin),
        (Op::Read, &plan),
        (Op::Canonicalize, &source),
        (Op::Canonicalize, &elsewhere),
    ];
    for (op, path) in calls {
        for kind in [ErrorKind::PermissionDenied, ErrorKind::Other] {
            let held = check(&[(op, path, kind)]);
            assert!(!held.is_empty(), "{op:?} {} failing with {kind:?} holds the folder", path.display());
            assert!(held.iter().all(|d| matches!(d, Dependency::Unknown(_))), "{op:?} {}: {held:?}", path.display());
            let shown = path.display().to_string();
            assert!(held.iter().any(|d| d.to_string().contains(&shown) && d.to_string().contains("cannot be checked")), "{held:?}");
        }
    }
    // "Not found" is absence: an entry gone from the root, a snapshot, origin or plan that is not
    // there, and a stored path whose file is gone (its folder answers).
    for (op, path) in [(Op::IsDir, &other), (Op::Canonicalize, &other), (Op::Read, &snapshot), (Op::Read, &origin), (Op::Read, &plan)] {
        assert_eq!(check(&[(op, path.as_path(), ErrorKind::NotFound)]), [], "{op:?} {} not found holds nothing", path.display());
    }

    // The counterexample: the other snapshot holds a source and a take inside the folder, and
    // both its files are denied.
    let inside = folder.join("Audio Files/A_01 1.wav");
    let mut refers = Session::default();
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4]] };
    crate::io::add_source(&mut refers, "A", buf, Some(&inside.to_string_lossy()), transit_audio_io::FileFormat::Wav);
    std::fs::write(&snapshot, refers.to_json().unwrap()).unwrap();
    std::fs::write(&plan, plan_naming(k.a, &inside)).unwrap();
    let before = tree(root);
    let readable = check(&[]);
    assert!(readable.len() >= 2 && readable.iter().all(|d| matches!(d, Dependency::Reference(_))), "{readable:?}");
    let denied = check(&[(Op::Read, snapshot.as_path(), ErrorKind::PermissionDenied), (Op::Read, plan.as_path(), ErrorKind::PermissionDenied)]);
    assert_eq!(denied.len(), 2, "{denied:?}");
    assert!(denied.iter().all(|d| matches!(d, Dependency::Unknown(_))), "{denied:?}");
    assert_eq!(tree(root), before, "the check writes and deletes nothing");
    assert!(folder.is_dir());
}

/// The disk, with one folder link emulated: every path under `link` resolves under `target`, as
/// the file system resolves a link before the names after it. Needs no privilege to create a link.
struct Linked {
    link: PathBuf,
    target: PathBuf,
}

impl Probe for Linked {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        match path.strip_prefix(&self.link) {
            Ok(rest) => Disk.canonicalize(&self.target.join(rest)),
            Err(_) => Disk.canonicalize(path),
        }
    }

    fn is_dir(&self, path: &Path) -> std::io::Result<bool> {
        Disk.is_dir(path)
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        Disk.read_to_string(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<std::io::Result<PathBuf>>> {
        Disk.read_dir(path)
    }
}

/// A plan in another snapshot names `<outside>/link/../take.wav`, where `link` leads to the
/// folder's `sub`: the file system resolves it to the folder's `take.wav`, so the folder holds,
/// whether the take exists or not. Folding the `..` first would have put it outside. Emulated
/// through the seam (no link is created, so it runs on every platform).
#[test]
fn a_link_then_a_parent_resolves_into_the_folder_through_the_seam() {
    let dir = transit_test_support::TestDir::created("kept-deps-link-seam");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder) = (&k.root, &k.folder);
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    let outside = dir.join("Outside");
    std::fs::create_dir_all(&outside).unwrap();
    let probe = Linked { link: outside.join("link"), target: folder.join("sub") };
    let other = root.join("Song 2");
    std::fs::create_dir_all(&other).unwrap();
    let names = |path: &Path| {
        std::fs::write(other.join("recording.json"), plan_naming(k.a, path)).unwrap();
        dependencies_with(&probe, root, folder, &[], None)
    };
    assert_eq!(names(&outside.join("take.wav")), [], "a take really outside holds nothing");
    let through = outside.join("link").join("..").join("take.wav");
    for exists in [false, true] {
        if exists {
            std::fs::write(folder.join("take.wav"), b"take").unwrap();
        }
        let held = names(&through);
        assert!(matches!(held.as_slice(), [Dependency::Reference(_)]), "take exists {exists}: {held:?}");
    }
}

/// The same with a real link, and the longest existing prefix: `<outside>/link/../take.wav` with
/// `link -> <folder>/sub` holds the folder (the take present or not); a path whose existing part
/// ends outside the folder but whose missing rest climbs back into it
/// (`<outside>/sibling/missing/../../<folder>/gone.wav`, `sibling -> <root>/G`) holds it; and a
/// path that leaves through the folder (`<outside>/link/../../Elsewhere`) holds it, since deleting
/// the folder breaks the way there. A plain path outside holds nothing. Links need privilege on
/// Windows, so this runs where they do not.
#[cfg(unix)]
#[test]
fn a_link_then_a_parent_resolves_into_the_folder() {
    let dir = transit_test_support::TestDir::created("kept-deps-link");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder) = (&k.root, &k.folder);
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    std::fs::create_dir_all(root.join("G")).unwrap();
    std::fs::create_dir_all(root.join("Elsewhere")).unwrap();
    let outside = dir.join("Outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(folder.join("sub"), outside.join("link")).unwrap();
    std::os::unix::fs::symlink(root.join("G"), outside.join("sibling")).unwrap();
    let other = root.join("Song 2");
    std::fs::create_dir_all(&other).unwrap();
    let names = |path: &Path| {
        std::fs::write(other.join("recording.json"), plan_naming(k.a, path)).unwrap();
        crate::kept_pass::deps::dependencies(root, folder, &[], None)
    };
    let held = |path: &Path| matches!(names(path).as_slice(), [Dependency::Reference(_)]);
    assert_eq!(names(&outside.join("take.wav")), [], "a take really outside holds nothing");
    let through = outside.join("link/../take.wav");
    assert!(held(&through), "the take is not there yet");
    std::fs::write(folder.join("take.wav"), b"take").unwrap();
    assert!(held(&through), "the take is there");
    let name = folder.file_name().unwrap();
    assert!(held(&outside.join("sibling/missing/../..").join(name).join("gone.wav")), "the missing rest climbs into the folder");
    assert!(held(&outside.join("link/../../Elsewhere")), "the way there goes through the folder");
}
