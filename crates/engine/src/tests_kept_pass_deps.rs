//! The dependency check's file system answers (ADR 0039 amendment, A.4): only "not found" proves
//! absence, every other failure holds the folder, and a path resolves through the file system
//! (links first) before anything is folded. Failures and links are injected through the check's
//! file system seam, so these run anywhere; the real-link case runs where links need no
//! privilege.

use super::fixture::{Setup, refused, tree};
use super::*;
use crate::io::Take;
use crate::kept_pass::deps::{Dependency, Disk, Node, Probe, dependencies_with};
use std::io::ErrorKind;

/// A file system call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Canonicalize,
    IsDir,
    Read,
    ReadDir,
    Node,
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

    fn node(&self, path: &Path) -> std::io::Result<Node> {
        self.fault(Op::Node, path)?;
        Disk.node(path)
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
/// holds it. (A node that cannot be looked at on the way to a stored path is among the calls.)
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
    // The walk asks for each node at its canonical location.
    let elsewhere_node = Disk.canonicalize(&elsewhere).unwrap();
    let calls: [(Op, &Path); 10] = [
        (Op::ReadDir, root.as_path()),
        (Op::Canonicalize, folder.as_path()),
        (Op::IsDir, &other),
        (Op::Canonicalize, &other),
        (Op::Read, &snapshot),
        (Op::Read, &origin),
        (Op::Read, &plan),
        (Op::Canonicalize, &source),
        (Op::Canonicalize, &elsewhere),
        (Op::Node, &elsewhere_node),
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

    fn node(&self, path: &Path) -> std::io::Result<Node> {
        if path == self.link { Ok(Node::Link(self.target.clone())) } else { Disk.node(path) }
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

/// The disk with links emulated: `links` maps a link's canonical location to its target as stored
/// (absolute, or relative to the link's folder), and `unclear` lists nodes that may redirect but
/// read as no link. Resolution follows the links as Unix does (a link before the names after it, a
/// `..` after one going to its target's parent, at most 40 of them), so every reading of the
/// check meets them as it would meet real ones. Needs no privilege, so it runs everywhere.
struct Links {
    links: Vec<(PathBuf, PathBuf)>,
    unclear: Vec<PathBuf>,
}

impl Links {
    fn target(&self, at: &Path) -> Option<&PathBuf> {
        self.links.iter().find(|(l, _)| l == at).map(|(_, t)| t)
    }
}

/// Where a link named `name` in the existing folder `parent` is, as the check sees it.
fn location(parent: &Path, name: &str) -> PathBuf {
    Disk.canonicalize(parent).unwrap().join(name)
}

impl Probe for Links {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        let mut path = path.to_path_buf();
        let mut hops = 0;
        'path: loop {
            let comps: Vec<std::path::Component<'_>> = path.components().collect();
            let base = comps.iter().position(|c| matches!(c, std::path::Component::RootDir)).ok_or(ErrorKind::InvalidInput)? + 1;
            let mut at = Disk.canonicalize(&comps[..base].iter().collect::<PathBuf>())?;
            for (i, c) in comps.iter().enumerate().skip(base) {
                match c {
                    std::path::Component::CurDir => {}
                    std::path::Component::ParentDir => {
                        at.pop();
                    }
                    std::path::Component::Normal(name) => {
                        let next = at.join(name);
                        if let Some(target) = self.target(&next) {
                            hops += 1;
                            if hops > 40 {
                                return Err(std::io::Error::other("too many links"));
                            }
                            let mut then = at.join(target);
                            for rest in &comps[i + 1..] {
                                then.push(rest.as_os_str());
                            }
                            path = then;
                            continue 'path;
                        }
                        at = Disk.canonicalize(&next)?;
                    }
                    _ => return Err(ErrorKind::InvalidInput.into()),
                }
            }
            return Ok(at);
        }
    }

    fn is_dir(&self, path: &Path) -> std::io::Result<bool> {
        Disk.is_dir(&self.canonicalize(path)?)
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        Disk.read_to_string(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<std::io::Result<PathBuf>>> {
        Disk.read_dir(path)
    }

    fn node(&self, path: &Path) -> std::io::Result<Node> {
        if self.unclear.iter().any(|u| u == path) {
            return Ok(Node::Unclear);
        }
        match self.target(path) {
            Some(target) => Ok(Node::Link(target.clone())),
            None => Disk.node(path),
        }
    }
}

/// The links of the intermediate-link cases, by name in `outside` (or in the folder `f`), each
/// with its target: `media` is a folder outside the folder holding (or not) `take.wav`.
/// - `link -> <f>/bridge`, `<f>/bridge -> media`: the review's counterexample.
/// - `l1 -> l2` (relative), `l2 -> <f>/hop`, `<f>/hop -> <outside>/l3`, `l3 -> ../Media`
///   (relative, with a parent): a chain of five links, one of them inside the folder.
/// - `c0 -> c1`, ..., `c32 -> <media>`: 33 links (the file system follows 40), none in the folder.
/// - `loop1 -> loop2`, `loop2 -> loop1`: a loop.
/// - `plain -> <media>`: one link that never touches the folder.
/// - `up -> <media>/sub`, `<media>/b -> <f>/bridge`, `x -> <f>/bridge`: a `..` after a link, so
///   `<outside>/up/../b` reaches the folder as Unix reads it (the parent of the link's target)
///   and `<outside>/up/../x` as Windows reads it (the `..` folded first). Either holds.
fn link_cases(outside: &Path, f: &Path, media: &Path) -> Vec<(PathBuf, String, PathBuf)> {
    let mut links = vec![
        (outside.to_path_buf(), "link".to_string(), f.join("bridge")),
        (f.to_path_buf(), "bridge".to_string(), media.to_path_buf()),
        (outside.to_path_buf(), "l1".to_string(), PathBuf::from("l2")),
        (outside.to_path_buf(), "l2".to_string(), f.join("hop")),
        (f.to_path_buf(), "hop".to_string(), outside.join("l3")),
        (outside.to_path_buf(), "l3".to_string(), Path::new("..").join(media.file_name().unwrap())),
        (outside.to_path_buf(), "loop1".to_string(), outside.join("loop2")),
        (outside.to_path_buf(), "loop2".to_string(), outside.join("loop1")),
        (outside.to_path_buf(), "plain".to_string(), media.to_path_buf()),
        (outside.to_path_buf(), "up".to_string(), media.join("sub")),
        (media.to_path_buf(), "b".to_string(), f.join("bridge")),
        (outside.to_path_buf(), "x".to_string(), f.join("bridge")),
    ];
    for n in 0..33 {
        let target = if n == 32 { media.to_path_buf() } else { PathBuf::from(format!("c{}", n + 1)) };
        links.push((outside.to_path_buf(), format!("c{n}"), target));
    }
    links
}

/// What the intermediate-link cases must give, through `check` (the dependencies when another
/// snapshot's plan names the path given): a link inside the folder on the way holds it although
/// the path and every prefix of it resolve outside (take present or not), a chain through the
/// folder holds it, a `..` after a link reaching the folder as either platform reads it holds it,
/// more links than the check follows and a loop are unknown, and a link that never touches the
/// folder holds nothing.
fn assert_link_cases(outside: &Path, media: &Path, check: &dyn Fn(&Path) -> Vec<Dependency>) {
    let reference = |path: PathBuf, what: &str| {
        let held = check(&path);
        assert!(matches!(held.as_slice(), [Dependency::Reference(_)]), "{what}: {held:?}");
    };
    let unknown = |path: PathBuf, what: &str| {
        let held = check(&path);
        assert!(matches!(held.as_slice(), [Dependency::Unknown(_)]), "{what}: {held:?}");
    };
    std::fs::create_dir_all(media.join("sub")).unwrap();
    std::fs::write(media.join("take.wav"), b"take").unwrap();
    assert_eq!(check(&outside.join("plain/take.wav")), [], "a link that never touches the folder holds nothing");
    reference(outside.join("up/../b/take.wav"), "a parent after a link, read as Unix reads it");
    reference(outside.join("up/../x/take.wav"), "a parent after a link, read as Windows reads it");
    reference(outside.join("link/take.wav"), "the review's counterexample, the take there");
    reference(outside.join("l1/take.wav"), "a chain of links through the folder");
    unknown(outside.join("c0/take.wav"), "33 links");
    unknown(outside.join("loop1/take.wav"), "a loop");
    std::fs::remove_file(media.join("take.wav")).unwrap();
    reference(outside.join("link/take.wav"), "the review's counterexample, the take gone");
    reference(outside.join("l1/take.wav"), "a chain of links through the folder, the take gone");
}

/// The review's counterexample (round 2) and its family through the seam: a plan in another
/// snapshot names `<outside>/link/take.wav`, `link -> <folder>/bridge`, `bridge -> <media>`. The
/// path and each of its prefixes resolve outside the folder, yet deleting the folder removes
/// `bridge` and breaks the path, so the folder holds. Also a five-link chain through the folder,
/// a `..` after a link read as each platform reads it, 33 links, a loop, a node that may redirect but reads as no link (unknown), and a link that
/// never touches the folder.
#[test]
fn a_link_inside_the_folder_on_the_way_holds_it_through_the_seam() {
    let dir = transit_test_support::TestDir::created("kept-deps-chain-seam");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder) = (&k.root, &k.folder);
    let (outside, media) = (dir.join("Outside"), dir.join("Media"));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&media).unwrap();
    let links = link_cases(&outside, folder, &media).into_iter().map(|(parent, name, target)| (location(&parent, &name), target)).collect();
    let probe = Links { links, unclear: vec![location(&outside, "odd")] };
    let other = root.join("Song 2");
    std::fs::create_dir_all(&other).unwrap();
    let check = |path: &Path| {
        std::fs::write(other.join("recording.json"), plan_naming(k.a, path)).unwrap();
        dependencies_with(&probe, root, folder, &[], None)
    };
    assert_link_cases(&outside, &media, &check);
    let held = check(&outside.join("odd/take.wav"));
    assert!(matches!(held.as_slice(), [Dependency::Unknown(_)]), "a node that may redirect: {held:?}");
    assert!(folder.is_dir());
}

/// The same with real links: the review's exact counterexample (`<outside>/link -> <folder>/bridge`,
/// `<folder>/bridge -> <media>`, `<media>/take.wav`, a plan naming `<outside>/link/take.wav`),
/// the five-link chain through the folder, 33 links (which the file system itself follows), a
/// loop, and a link that never touches the folder. Links need privilege on Windows, so this runs
/// where they do not.
#[cfg(unix)]
#[test]
fn a_link_inside_the_folder_on_the_way_holds_it() {
    let dir = transit_test_support::TestDir::created("kept-deps-chain");
    let k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let (root, folder) = (&k.root, &k.folder);
    let (outside, media) = (dir.join("Outside"), dir.join("Media"));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&media).unwrap();
    for (parent, name, target) in link_cases(&outside, folder, &media) {
        std::os::unix::fs::symlink(target, parent.join(name)).unwrap();
    }
    let other = root.join("Song 2");
    std::fs::create_dir_all(&other).unwrap();
    let check = |path: &Path| {
        std::fs::write(other.join("recording.json"), plan_naming(k.a, path)).unwrap();
        crate::kept_pass::deps::dependencies(root, folder, &[], None)
    };
    assert_link_cases(&outside, &media, &check);
    assert!(folder.is_dir());
}
