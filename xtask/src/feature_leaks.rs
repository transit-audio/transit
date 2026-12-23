//! `cargo xtask feature-leaks`: every selection of packages builds a dependency with the same
//! features, so that one test build serves them all.
//!
//! Cargo unifies the features of a dependency over the packages it is asked for. When
//! `cargo test -p transit-mix` resolves `serde` without a feature that `cargo test --workspace` turns
//! on (another crate asks for it), Cargo builds `serde` again, and every crate above it. This check
//! reads the test build's graph (`cargo tree`, normal, build and dev edges) of `--workspace`, of the
//! workspace without the app, and of each package alone, for the three desktop platforms, and refuses
//! a dependency whose feature list in a smaller selection is not one the whole workspace builds.
//!
//! The remedy is to name the missing features where only test builds see them: in the test feature of
//! the lowest crate of ours that brings the dependency, or in the dev-dependencies of the leaking
//! package (docs/contributing/evidence/gates.md). A shipped program never has them (`release_features`
//! checks that). A difference that must stay has a row in [`ALLOWED`].
//!
//! A platform's build scripts and procedural macros are resolved for the machine the check runs on;
//! everything else is resolved for the platform named.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::Mutex;

/// The platforms the app ships for.
pub const PLATFORMS: &[&str] = &["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"];

/// The app: gates also run over the workspace without it.
const APP: &str = "transit";

/// A difference that must stay: `package`, in the test build of `selection`, may differ from the
/// workspace build in `features` and in nothing else.
pub struct Allowed {
    pub selection: &'static str,
    pub package: &'static str,
    pub features: &'static [&'static str],
    /// Why; for the reader of the table.
    #[allow(dead_code)]
    pub reason: &'static str,
}

/// A package's own test-only feature: a workspace run turns it on for the packages that depend on it,
/// and the package's own run is the one that tests its library as it ships.
const AS_IT_SHIPS: &str = "the package's own test run has its library as it ships; nothing else is built again";

const fn own(package: &'static str, features: &'static [&'static str]) -> Allowed {
    Allowed { selection: package, package, features, reason: AS_IT_SHIPS }
}

/// A row that matches no difference on any platform fails the check until it is removed.
pub const ALLOWED: &[Allowed] = &[
    own("transit-playback", &["test-hooks"]),
    own("transit-host-common", &["test-hooks"]),
    own("transit-midi-io", &["fake"]),
    own("transit-rt", &["testing"]),
    own("transit-instrument-core", &["testing"]),
    own("transit-sampler-core", &["testing"]),
    own("transit-parametric-eq", &["testing"]),
    own("transit-multiband-dynamics", &["testing"]),
    Allowed {
        selection: "audio-bench",
        package: "transit-playback",
        features: &["test-hooks"],
        reason: "the native JACK step of ci.yml tests audio-bench and playback in one run, the one that has playback as it ships on Linux",
    },
];

/// A crate as one build has it: its name and version, and whether it is built for the machine that
/// builds (a build script, a procedural macro, or below one). Cargo resolves the two apart.
type Crate = (String, bool);
type Features = BTreeSet<String>;
/// One compiled form of a crate.
type Unit = (Crate, Features);

/// A resolved graph: every unit, with the units it is built from (dev-dependencies left out: they
/// belong to a package's tests, not to its library).
#[derive(Default)]
pub struct Graph(BTreeMap<Unit, BTreeSet<Unit>>);

/// A crate one selection builds with a feature list the workspace does not build.
#[derive(Debug, PartialEq, Eq)]
pub struct Leak {
    pub krate: Crate,
    /// Features the workspace turns on and the selection does not.
    pub missing: Features,
    /// Features the selection turns on and the workspace does not.
    pub extra: Features,
}

impl std::fmt::Display for Leak {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (name, host) = &self.krate;
        write!(f, "{name}{}", if *host { " (build time)" } else { "" })?;
        let list = |s: &Features| s.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
        if !self.missing.is_empty() {
            write!(f, ": without {}", list(&self.missing))?;
        }
        if !self.extra.is_empty() {
            write!(f, ": with {}", list(&self.extra))?;
        }
        Ok(())
    }
}

/// The section of a package's children that the listing is in.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Section {
    #[default]
    Normal,
    Build,
    Dev,
}

/// Reads a `cargo tree --charset ascii -f "{p}|{f}"` listing.
pub fn parse(listing: &str) -> Result<Graph, String> {
    let mut graph = Graph::default();
    // The units from the root to the last line's, and the section each depth is in.
    let mut path: Vec<Unit> = Vec::new();
    let mut sections: Vec<Section> = Vec::new();
    for line in listing.lines().filter(|l| !l.trim().is_empty()) {
        let text = line.trim_start_matches(['|', '`', '-', ' ']);
        // Every level is four columns wide.
        let depth = (line.len() - text.len()) / 4;
        if let Some(header) = text.strip_prefix('[') {
            let section = if header.starts_with("build-") { Section::Build } else { Section::Dev };
            sections.resize(depth + 2, Section::Normal);
            sections[depth + 1] = section;
            continue;
        }
        let Some((package, features)) = text.split_once('|') else { return Err(format!("cargo tree: no feature list in `{line}`")) };
        let mut words = package.split(' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else { return Err(format!("cargo tree: no version in `{line}`")) };
        if depth > path.len() {
            return Err(format!("cargo tree: `{line}` has no parent"));
        }
        path.truncate(depth);
        sections.resize(depth + 1, Section::Normal);
        let section = sections[depth];
        let host = package.contains("(proc-macro)") || section == Section::Build || path.last().is_some_and(|((_, host), _)| *host);
        let features = features.trim_end_matches(" (*)").split(',').filter(|f| !f.is_empty()).map(str::to_string).collect();
        let unit: Unit = ((format!("{name} {version}"), host), features);
        graph.0.entry(unit.clone()).or_default();
        if section != Section::Dev
            && let Some(children) = path.last().and_then(|parent| graph.0.get_mut(parent))
        {
            children.insert(unit.clone());
        }
        path.push(unit);
    }
    if graph.0.is_empty() { Err("cargo tree listed no package".into()) } else { Ok(graph) }
}

/// The crates `selection` builds with a feature list `workspace` does not have.
pub fn leaks(workspace: &Graph, selection: &Graph) -> Vec<Leak> {
    let mut built: BTreeMap<&Crate, Vec<&Features>> = BTreeMap::new();
    for (krate, features) in workspace.0.keys() {
        built.entry(krate).or_default().push(features);
    }
    let mut found = Vec::new();
    for (krate, features) in selection.0.keys() {
        let forms = built.get(krate).map(Vec::as_slice).unwrap_or_default();
        if forms.contains(&features) {
            continue;
        }
        // Against the closest of the workspace's forms (there is one, but for unusual graphs).
        let nearest = forms.iter().min_by_key(|form| form.symmetric_difference(features).count());
        let none = Features::new();
        let form = nearest.copied().unwrap_or(&none);
        found.push(Leak {
            krate: krate.clone(),
            missing: form.difference(features).cloned().collect(),
            extra: features.difference(form).cloned().collect(),
        });
    }
    found
}

/// How many units of `selection` Cargo builds again after a workspace build: the leaking ones and
/// every unit above one.
pub fn rebuilt(workspace: &Graph, selection: &Graph) -> usize {
    let mut again: BTreeSet<&Unit> = selection.0.keys().filter(|unit| !workspace.0.contains_key(*unit)).collect();
    loop {
        let before = again.len();
        for (unit, below) in &selection.0 {
            if below.iter().any(|b| again.contains(b)) {
                again.insert(unit);
            }
        }
        if again.len() == before {
            return before;
        }
    }
}

/// The row of `allowed` that covers `leak` in `selection`.
fn covering(allowed: &[Allowed], selection: &str, leak: &Leak) -> Option<usize> {
    allowed.iter().position(|a| {
        a.selection == selection
            && leak.krate.0.split(' ').next() == Some(a.package)
            && leak.missing.iter().chain(&leak.extra).all(|f| a.features.contains(&f.as_str()))
    })
}

/// Checks every selection's graph (named, with its platform) against its platform's workspace graph.
pub fn check(workspaces: &BTreeMap<&str, Graph>, selections: &[(&str, String, Graph)], allowed: &[Allowed]) -> Result<(), String> {
    let mut problems = Vec::new();
    let mut used = BTreeSet::new();
    for (platform, selection, graph) in selections {
        let Some(workspace) = workspaces.get(platform) else { return Err(format!("no workspace graph for {platform}")) };
        let mut leaking = Vec::new();
        for leak in leaks(workspace, graph) {
            match covering(allowed, selection, &leak) {
                Some(row) => {
                    used.insert(row);
                }
                None => leaking.push(format!("    {leak}")),
            }
        }
        if !leaking.is_empty() {
            let count = rebuilt(workspace, graph);
            problems.push(format!("  {platform}, {selection}: {} leak, {count} crates built again\n{}", leaking.len(), leaking.join("\n")));
        }
    }
    for (row, a) in allowed.iter().enumerate().filter(|(row, _)| !used.contains(row)) {
        problems.push(format!("  ALLOWED row {row} ({} in {}) matches no difference: remove it", a.package, a.selection));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "feature-leaks: a test build of part of the workspace builds these again, with other features than a workspace test build \
             (name the features in a dev-dependency; see xtask/src/feature_leaks.rs):\n{}",
            problems.join("\n")
        ))
    }
}

/// `cargo tree` over the test build of `selection` on `platform`.
fn tree(mut cargo: Command, selection: &[&str], platform: &str) -> Result<Graph, String> {
    let out = cargo
        .args(["tree", "--locked", "-e", "normal,build,dev", "--charset", "ascii", "-f", "{p}|{f}", "--target", platform])
        .args(selection)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("cargo tree {} failed: {}", selection.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// Runs the check over `packages` (every workspace member) with `cargo` (a command at the workspace root).
pub fn run(packages: &[String], cargo: impl Fn() -> Command + Sync) -> Result<(), String> {
    let mut selections: Vec<Vec<&str>> = vec![vec!["--workspace"], vec!["--workspace", "--exclude", APP]];
    selections.extend(packages.iter().map(|p| vec!["-p", p.as_str()]));
    let mut jobs: Vec<(&str, &[&str])> =
        PLATFORMS.iter().flat_map(|&platform| selections.iter().map(move |s| (platform, s.as_slice()))).collect();
    jobs.reverse();
    let (jobs, results) = (Mutex::new(jobs), Mutex::new(Vec::new()));
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = jobs.lock().ok().and_then(|mut jobs| jobs.pop());
                    let Some((platform, selection)) = next else { return };
                    let graph = tree(cargo(), selection, platform);
                    if let Ok(mut results) = results.lock() {
                        results.push((platform, selection, graph));
                    }
                }
            });
        }
    });
    let mut results = results.into_inner().map_err(|e| e.to_string())?;
    if results.len() != PLATFORMS.len() * selections.len() {
        return Err("feature-leaks: a selection was not read".into());
    }
    results.sort_by_key(|(platform, selection, _)| (*platform, selection.to_vec()));
    let (mut workspaces, mut parts) = (BTreeMap::new(), Vec::new());
    for (platform, selection, graph) in results {
        if selection == ["--workspace"] {
            workspaces.insert(platform, graph?);
        } else {
            // A package goes by its name, the workspace without the app by its arguments.
            let name = selection.strip_prefix(&["-p"]).unwrap_or(selection).join(" ");
            parts.push((platform, name, graph?));
        }
    }
    check(&workspaces, &parts, ALLOWED)?;
    println!("feature-leaks: ok ({} selections on {} platforms)", selections.len(), PLATFORMS.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The workspace: `app` turns on `serde/alloc`; the derive macro's `syn` has `full`.
    const WORKSPACE: &str = "\
app v0.1.0 (E:\\w\\app)|
|-- lib v0.1.0 (E:\\w\\lib)|
|   `-- serde v1.0.0|alloc,std
|       `-- serde_derive v1.0.0 (proc-macro)|default
|           `-- syn v3.0.0|full
`-- serde v1.0.0|alloc,std (*)

lib v0.1.0 (E:\\w\\lib)| (*)
[dev-dependencies]
`-- syn v3.0.0|parsing
";

    fn alone(serde: &str, syn: &str) -> String {
        format!(
            "lib v0.1.0 (E:\\w\\lib)|\n`-- serde v1.0.0|{serde}\n    `-- serde_derive v1.0.0 (proc-macro)|default\n        `-- syn v3.0.0|{syn}\n"
        )
    }

    fn run_check(listing: &str, allowed: &[Allowed]) -> Result<(), String> {
        let workspaces = BTreeMap::from([("p", parse(WORKSPACE)?)]);
        check(&workspaces, &[("p", "lib".to_string(), parse(listing)?)], allowed)
    }

    fn row(features: &'static [&'static str]) -> Allowed {
        Allowed { selection: "lib", package: "serde", features, reason: "a fixture" }
    }

    #[test]
    fn a_package_that_builds_what_the_workspace_builds_passes() {
        assert_eq!(run_check(&alone("alloc,std", "full"), &[]), Ok(()));
    }

    #[test]
    fn a_missing_feature_is_refused_and_named_with_the_crates_built_again() {
        let error = run_check(&alone("std", "full"), &[]).unwrap_err();
        assert!(error.contains("p, lib: 1 leak, 2 crates built again\n    serde v1.0.0: without alloc"), "{error}");
    }

    #[test]
    fn an_extra_feature_is_refused() {
        let error = run_check(&alone("alloc,rc,std", "full"), &[]).unwrap_err();
        assert!(error.contains("serde v1.0.0: with rc"), "{error}");
    }

    /// `syn` with `parsing` alone is what the workspace builds for its programs, not for its macros.
    #[test]
    fn a_build_time_crate_is_compared_with_build_time_crates_only() {
        let error = run_check(&alone("alloc,std", "parsing"), &[]).unwrap_err();
        assert!(error.contains("1 leak, 4 crates built again\n    syn v3.0.0 (build time): without full: with parsing"), "{error}");
    }

    #[test]
    fn a_build_dependency_and_what_is_below_it_are_build_time_and_the_next_package_is_not() {
        let graph = parse(
            "a v1.0.0|\n|-- b v1.0.0|\n|   |-- c v1.0.0|\n|   [build-dependencies]\n|   `-- cc v1.0.0|\n|       `-- d v1.0.0|\n`-- e v1.0.0|\n    `-- f v1.0.0|\n",
        );
        let host: Vec<(String, bool)> = graph.map(|g| g.0.into_keys().map(|(krate, _)| krate).collect()).unwrap_or_default();
        let expected = [("a", false), ("b", false), ("c", false), ("cc", true), ("d", true), ("e", false), ("f", false)];
        assert_eq!(host, expected.map(|(name, host)| (format!("{name} v1.0.0"), host)));
    }

    #[test]
    fn an_allowed_difference_passes_and_covers_its_own_features_only() {
        assert_eq!(run_check(&alone("std", "full"), &[row(&["alloc"])]), Ok(()));
        assert!(run_check(&alone("", "full"), &[row(&["alloc"])]).is_err(), "`std` is missing too");
    }

    #[test]
    fn a_row_that_matches_nothing_is_refused() {
        let error = run_check(&alone("alloc,std", "full"), &[row(&["alloc"])]).unwrap_err();
        assert!(error.contains("matches no difference"), "{error}");
    }

    #[test]
    fn a_listing_that_cannot_be_read_is_an_error() {
        assert!(parse("").is_err());
        assert!(parse("serde v1.0.0\n").is_err(), "no feature list");
        assert!(parse("        `-- serde v1.0.0|std\n").is_err(), "no parent");
    }
}
