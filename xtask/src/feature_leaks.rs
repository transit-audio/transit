//! `cargo xtask feature-leaks`: every selection of packages builds a dependency with the same
//! features, so that one test build serves them all.
//!
//! Cargo unifies the features of a dependency over the packages it is asked for. When
//! `cargo test -p transit-mix` resolves `serde` without a feature that `cargo test --workspace` turns
//! on (another crate asks for it), Cargo builds `serde` again, and every crate above it. This check
//! reads the resolved packages and features (`cargo tree`, normal, build and dev edges) of `--workspace`, of the
//! workspace without the app, and of each package alone, for the three desktop platforms, and refuses
//! a dependency whose feature list in a smaller selection is not one the whole workspace builds.
//!
//! One more thing splits a build. A crate that both a program and a macro or build script use with the
//! same features is built once, for both, with the program's debug information. In a selection where
//! only macros use it, Cargo builds it without, and then everything above it again (`unicode-ident`,
//! below every derive macro, is the case that matters). The check tells the two apart ([`Use`]).
//!
//! The program `cargo xtask` itself is a selection too, without dev-dependencies. A test run builds that program
//! for its integration tests. When the features differ, Cargo links it again over the one that is running, and
//! `cargo xtask ci` fails at its test step on Windows, where a running program cannot be replaced.
//!
//! The remedy is to name the missing features where only test builds see them: in the test feature of
//! the lowest crate of ours that brings the dependency, or in the dev-dependencies of the leaking
//! package (docs/contributing/evidence/gates.md); for the xtask program, in its ordinary dependencies. A shipped program never has them (`release_features`
//! checks that). A difference that must stay has a row in [`ALLOWED`].
//!
//! Each platform is resolved as on a machine of that platform, whatever machine the check runs on: the
//! features of build scripts and procedural macros depend on it. Cargo asks `rustc` what it runs on, so
//! the check names this program as Cargo's `rustc` and answers for the platform ([`answer_as_rustc`]).
//! Nothing is compiled.
//!
//! The check models what Cargo builds; it does not read Cargo's own list of units (`--unit-graph`, which
//! needs a nightly Cargo). A green check does not see:
//!
//! - Profiles. "A program and a macro share one build" also needs one optimization level for both, true
//!   here only because `[profile.dev.package."*"]` in `Cargo.toml` gives build-time crates the level of
//!   the others. Without it, or with a profile entry for one crate, [`Use::Shared`] is wrong.
//! - `RUSTFLAGS`, Cargo configuration and any other environment that differs between two runs.
//! - Compiler flags at all, though a `--cfg` or a target feature in them can turn a dependency on. The check
//!   resolves with an empty `CARGO_ENCODED_RUSTFLAGS`, which overrides the caller's flags and also those of
//!   the repository's own Cargo configuration. The repository sets none there today; flags added to
//!   `.cargo/config.toml` would not be modeled, as the static C runtime of the Windows packaging build
//!   (`packaging/windows/package.ps1`) is not.
//! - Build scripts that run again (a changed file or variable they watch), and what is above them.
//! - Runs of several packages (`-p a -p b`, as in the native JACK step of ci.yml), whose features are
//!   those of all of them together, and runs with `--features`. The check resolves each package alone and
//!   the two workspace selections only. A dev-dependency added to one package of such a step can turn on a
//!   test feature of a crate that another package of the step is there to test as shipped, while every
//!   package alone still matches its rows. Only a review of the manifests protects what these steps test
//!   as shipped.
//! - A test feature turned back on for one platform only. A row of [`ALLOWED`] counts as used when it
//!   matches on any platform, so the others keep it alive.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::Mutex;

/// The platforms the app ships for.
pub const PLATFORMS: &[&str] = &["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"];

/// The app: gates also run over the workspace without it.
const APP: &str = "transit";

/// What `cargo xtask` builds and runs: no dev-dependencies.
const PROGRAM: &[&str] = &["-p", "xtask"];
const PROGRAM_NAME: &str = "the program cargo xtask runs";

/// The edges Cargo builds for a test run, and for a program alone.
const TEST_BUILD: &str = "normal,build,dev";
const PROGRAM_BUILD: &str = "normal,build";

/// A crate, and the features a selection may have it with or without.
type Seams = (&'static str, &'static [&'static str]);

/// Differences that must stay: each of `crates`, in the test build of `selection`, may differ from the
/// workspace build in the features named with it and in nothing else.
pub struct Allowed {
    pub selection: &'static str,
    pub crates: &'static [Seams],
    /// Why; for the reader of the table.
    #[allow(dead_code)]
    pub reason: &'static str,
}

/// A workspace run turns the test-only features of every crate on. Each package's own run has the crates
/// below it without, unless its tests need one: only there does a test see a defect that exists only in
/// the code as it ships. That run builds those crates of ours again, and no one else's.
const AS_SHIPPED: &str = "tested as shipped: a workspace run compiles the test seams into the crate, and a defect that exists only \
    without them would pass every other test";

const fn shipped(selection: &'static str, crates: &'static [Seams]) -> Allowed {
    Allowed { selection, crates, reason: AS_SHIPPED }
}

const fn proptest_alone(selection: &'static str) -> Allowed {
    let reason = "the macro and syn 2 would cost the package tested alone more than the few crates built again";
    Allowed { selection, crates: &[("zerocopy", &["derive", "zerocopy-derive"])], reason }
}

const DSP: &[Seams] = &[
    ("transit-dsp", &["testing"]),
    ("transit-granular", &["testing"]),
    ("transit-macro-osc", &["testing"]),
    ("transit-modal-voice", &["testing"]),
    ("transit-random-sequencer", &["testing"]),
    ("transit-resonator", &["testing"]),
    // `default` is `std`, which transit-dsp asks for by name.
    ("transit-instrument-core", &["default", "testing"]),
    ("transit-multiband-dynamics", &["default", "testing"]),
    ("transit-parametric-eq", &["default", "testing"]),
    ("transit-sampler-core", &["default", "testing"]),
];
const RT: &[Seams] = &[("transit-rt", &["testing"])];
const HOST_COMMON: &[Seams] = &[("transit-host-common", &["test-hooks"])];
const HOSTS: &[Seams] = &[("transit-clap-host", &["test-hooks"]), ("transit-vst3-host", &["test-hooks"])];
const PLUGIN_HOST: &[Seams] = &[("transit-plugin-host", &["testing"])];
const MIX: &[Seams] = &[("transit-mix", &["oracle", "testing"])];
const ENGINE: &[Seams] = &[("transit-engine", &["test-hooks"])];
const MIDI_IO: &[Seams] = &[("transit-midi-io", &["fake"])];
const PLAYBACK: &[Seams] = &[("transit-playback", &["test-hooks"])];

/// A row with a crate that matches no difference on any platform fails the check until it is corrected:
/// so does a change that gives one of these runs a test feature it was without.
pub const ALLOWED: &[Allowed] = &[
    shipped("transit-instrument-core", &[("transit-instrument-core", &["testing"])]),
    shipped("transit-multiband-dynamics", &[("transit-multiband-dynamics", &["testing"])]),
    shipped("transit-parametric-eq", &[("transit-parametric-eq", &["testing"])]),
    shipped("transit-sampler-core", &[("transit-sampler-core", &["testing"])]),
    shipped("transit-rt", RT),
    shipped("transit-midi-io", MIDI_IO),
    shipped("transit-host-common", RT),
    shipped("transit-host-common", HOST_COMMON),
    shipped("transit-au-host", DSP),
    shipped("transit-clap-host", DSP),
    shipped("transit-clap-host", RT),
    shipped("transit-vst3-host", DSP),
    shipped("transit-vst3-host", RT),
    shipped("transit-plugin-host", DSP),
    shipped("transit-mix", &[("transit-mix", &["oracle"])]),
    shipped("transit-engine", DSP),
    shipped("transit-engine", MIX),
    shipped("transit-playback", MIX),
    shipped("transit-playback", PLAYBACK),
    shipped("transit-ui-studio", DSP),
    shipped("transit-ui-studio", &[("transit-mix", &["testing"])]),
    shipped("audio-bench", DSP),
    shipped("audio-bench", MIX),
    shipped("audio-bench", PLUGIN_HOST),
    shipped("audio-bench", PLAYBACK),
    shipped("transit-automation", DSP),
    shipped("transit-automation", RT),
    shipped("transit-automation", HOST_COMMON),
    shipped("transit-automation", HOSTS),
    shipped("transit-automation", PLUGIN_HOST),
    shipped("transit-automation", MIX),
    shipped("transit-automation", ENGINE),
    shipped("transit-cli", DSP),
    shipped("transit-cli", RT),
    shipped("transit-cli", PLUGIN_HOST),
    shipped("transit-cli", MIX),
    shipped("transit-cli", ENGINE),
    shipped("transit", DSP),
    shipped("transit", RT),
    shipped("transit", PLUGIN_HOST),
    shipped("transit", MIX),
    shipped("transit", ENGINE),
    shipped("transit", MIDI_IO),
    shipped("transit", PLAYBACK),
    // Only the app's graphics library asks for `zerocopy/derive`. Named here, it would add a macro and syn 2
    // to the build of these three in an empty target directory, about a fifth of it for transit-dsp; not
    // named, five small crates (up to `proptest`) and the package's own tests are built again.
    proptest_alone("transit-dsp"),
    proptest_alone("transit-midi"),
    proptest_alone("transit-audio-io"),
];

/// What a build makes a crate for. Cargo resolves the features of the two kinds apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Use {
    /// The programs and libraries themselves.
    Program,
    /// The machine that builds (a build script, a procedural macro, or below one).
    BuildTime,
    /// The machine that builds, sharing the build a program has with the same features.
    Shared,
}

/// A crate as one build has it: its name and version, and its use.
type Crate = (String, Use);
type Features = BTreeSet<String>;
/// One compiled form of a crate.
type Unit = (Crate, Features);

/// A resolved graph: every unit, with the units it is built from (dev-dependencies left out: they
/// belong to a package's tests, not to its library).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Graph(BTreeMap<Unit, BTreeSet<Unit>>);

/// A crate one selection builds with a feature list the workspace does not build.
#[derive(Debug, PartialEq, Eq)]
pub struct Leak {
    pub krate: Crate,
    /// The features are the workspace's, but there a program shares the build (or does here alone).
    pub shared: bool,
    /// Features the workspace turns on and the selection does not.
    pub missing: Features,
    /// Features the selection turns on and the workspace does not.
    pub extra: Features,
}

impl std::fmt::Display for Leak {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (name, used) = &self.krate;
        write!(f, "{name}{}", if *used == Use::Program { "" } else { " (build time)" })?;
        if self.shared {
            return match used {
                Use::Shared => write!(f, ": a program shares this build, and none does in the workspace"),
                _ => write!(f, ": no program shares this build, and one does in the workspace (name it as a plain dependency)"),
            };
        }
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

/// A unit as the listing has it: whether it is for the machine that builds.
type HostUnit = ((String, bool), Features);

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
    let mut graph: BTreeMap<HostUnit, BTreeSet<HostUnit>> = BTreeMap::new();
    // The units from the root to the last line's, and the section each depth is in.
    let mut path: Vec<HostUnit> = Vec::new();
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
        let unit: HostUnit = ((format!("{name} {version}"), host), features);
        graph.entry(unit.clone()).or_default();
        if section != Section::Dev
            && let Some(children) = path.last().and_then(|parent| graph.get_mut(parent))
        {
            children.insert(unit.clone());
        }
        path.push(unit);
    }
    if graph.is_empty() {
        return Err("cargo tree listed no package".into());
    }
    let used = |unit: &HostUnit| -> Unit {
        let ((name, host), features) = unit;
        let program = ((name.clone(), false), features.clone());
        let used = match host {
            false => Use::Program,
            true if graph.contains_key(&program) => Use::Shared,
            true => Use::BuildTime,
        };
        ((name.clone(), used), features.clone())
    };
    Ok(Graph(graph.iter().map(|(unit, below)| (used(unit), below.iter().map(used).collect())).collect()))
}

/// The crates `selection` builds as `workspace` does not.
pub fn leaks(workspace: &Graph, selection: &Graph) -> Vec<Leak> {
    let mut built: BTreeMap<(&str, bool), Vec<&Features>> = BTreeMap::new();
    for ((name, used), features) in workspace.0.keys() {
        built.entry((name, *used == Use::Program)).or_default().push(features);
    }
    let mut found = Vec::new();
    for unit in selection.0.keys().filter(|unit| !workspace.0.contains_key(*unit)) {
        let (krate, features) = unit;
        let forms = built.get(&(krate.0.as_str(), krate.1 == Use::Program)).map(Vec::as_slice).unwrap_or_default();
        // Against the closest of the workspace's forms (there is one, but for unusual graphs).
        let nearest = forms.iter().min_by_key(|form| form.symmetric_difference(features).count());
        let none = Features::new();
        let form = nearest.copied().unwrap_or(&none);
        found.push(Leak {
            krate: krate.clone(),
            shared: nearest.is_some_and(|form| *form == features),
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

/// Where `allowed` covers `leak` in `selection`: the row, and the crate in it.
fn covering(allowed: &[Allowed], selection: &str, leak: &Leak) -> Option<(usize, usize)> {
    let name = leak.krate.0.split(' ').next()?;
    let covers = |(krate, features): &Seams| *krate == name && leak.missing.iter().chain(&leak.extra).all(|f| features.contains(&f.as_str()));
    if leak.shared {
        return None;
    }
    allowed.iter().enumerate().filter(|(_, a)| a.selection == selection).find_map(|(row, a)| Some((row, a.crates.iter().position(covers)?)))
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
    for (row, a) in allowed.iter().enumerate() {
        for (_, (krate, _)) in a.crates.iter().enumerate().filter(|(at, _)| !used.contains(&(row, *at))) {
            problems.push(format!(
                "  ALLOWED row {row} ({krate} in {}) matches no difference: remove it, or the test feature that run has now",
                a.selection
            ));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "feature-leaks: a test build of part of the workspace builds these again, with other features than a workspace test build \
             (name the features in a dev-dependency, or for the xtask program in a dependency; but no dependency may turn on `test-hooks` of \
             transit-realtime-publish: remove the one that does; see xtask/src/feature_leaks.rs):\n{}",
            problems.join("\n")
        ))
    }
}

/// Set for a `cargo tree` whose `rustc` is this program: the platform to answer for.
pub const HOST: &str = "XTASK_FEATURE_LEAKS_HOST";
/// The `rustc` that knows the rest.
const REAL_RUSTC: &str = "XTASK_FEATURE_LEAKS_RUSTC";

/// `rustc` with `args`, on a machine of `platform`: the answer to `-vV` names it as the host, and every
/// other question is about it unless it names a target.
pub fn answer_as_rustc(platform: &str, args: &[String]) -> Result<(), String> {
    let mut rustc = Command::new(std::env::var_os(REAL_RUSTC).unwrap_or_else(|| "rustc".into()));
    rustc.args(args);
    if args.iter().any(|a| a == "-vV") {
        let out = rustc.output().map_err(|e| e.to_string())?;
        print!("{}", with_host(&String::from_utf8_lossy(&out.stdout), platform));
        return if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) };
    }
    if !args.iter().any(|a| a.starts_with("--target")) {
        rustc.args(["--target", platform]);
    }
    let status = rustc.status().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("rustc failed ({status})")) }
}

/// The output of `rustc -vV` with `platform` as its host.
fn with_host(version: &str, platform: &str) -> String {
    version.lines().map(|l| if l.starts_with("host: ") { format!("host: {platform}\n") } else { format!("{l}\n") }).collect()
}

/// Makes `cargo` take `this` program for its `rustc`, on a machine of `platform`.
fn resolve_on<'a>(cargo: &'a mut Command, this: &std::path::Path, platform: &str) -> &'a mut Command {
    cargo
        .env(REAL_RUSTC, std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .env("RUSTC", this)
        // A wrapper (a compiler cache) would be handed this program as the compiler. Empty means none, also
        // where Cargo's configuration names one.
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        // Set, even to nothing, it takes the place of `RUSTFLAGS` and of the flags in Cargo's configuration.
        .env("CARGO_ENCODED_RUSTFLAGS", "")
        .env(HOST, platform)
        // Cargo keeps `rustc`'s answers in the target directory; these are not for the next build.
        .env("CARGO_CACHE_RUSTC_INFO", "0")
}

/// `cargo tree` over the test build of `selection` on `platform`; `this` is the program that answers as `rustc`.
#[cfg(test)]
pub fn tree(cargo: Command, this: &std::path::Path, selection: &[&str], platform: &str) -> Result<Graph, String> {
    tree_of(cargo, this, TEST_BUILD, selection, platform)
}

/// `cargo tree` over the build with `edges` of `selection`.
fn tree_of(mut cargo: Command, this: &std::path::Path, edges: &str, selection: &[&str], platform: &str) -> Result<Graph, String> {
    let out = resolve_on(crate::for_reading(&mut cargo), this, platform)
        .args(["tree", "--locked", "-e", edges, "--charset", "ascii", "-f", "{p}|{f}", "--target", platform])
        .args(selection)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("cargo tree {} failed: {}", selection.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// Every selection of a workspace of `packages`, with the edges its build has.
fn selections(packages: &[String]) -> Vec<(&'static str, Vec<&str>)> {
    let mut all = vec![(TEST_BUILD, vec!["--workspace"]), (TEST_BUILD, vec!["--workspace", "--exclude", APP])];
    all.extend(packages.iter().map(|p| (TEST_BUILD, vec!["-p", p.as_str()])));
    all.push((PROGRAM_BUILD, PROGRAM.to_vec()));
    all
}

/// Runs the check over `packages` (every workspace member) with `cargo` (a command at the workspace root).
pub fn run(packages: &[String], cargo: impl Fn() -> Command + Sync) -> Result<(), String> {
    let selections = selections(packages);
    let mut jobs: Vec<(&str, &str, &[&str])> =
        PLATFORMS.iter().flat_map(|&platform| selections.iter().map(move |(edges, s)| (platform, *edges, s.as_slice()))).collect();
    jobs.reverse();
    let (jobs, results) = (Mutex::new(jobs), Mutex::new(Vec::new()));
    let this = std::env::current_exe().map_err(|e| e.to_string())?;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = jobs.lock().ok().and_then(|mut jobs| jobs.pop());
                    let Some((platform, edges, selection)) = next else { return };
                    let graph = tree_of(cargo(), &this, edges, selection, platform);
                    if let Ok(mut results) = results.lock() {
                        results.push((platform, edges, selection, graph));
                    }
                }
            });
        }
    });
    let mut results = results.into_inner().map_err(|e| e.to_string())?;
    if results.len() != PLATFORMS.len() * selections.len() {
        return Err("feature-leaks: a selection was not read".into());
    }
    results.sort_by_key(|(platform, edges, selection, _)| (*platform, selection.to_vec(), *edges));
    let (mut workspaces, mut parts) = (BTreeMap::new(), Vec::new());
    for (platform, edges, selection, graph) in results {
        if selection == ["--workspace"] {
            workspaces.insert(platform, graph?);
        } else {
            // A package goes by its name, the workspace without the app by its arguments.
            let package = selection.strip_prefix(&["-p"]).unwrap_or(selection).join(" ");
            let name = if edges == PROGRAM_BUILD { PROGRAM_NAME.to_string() } else { package };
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

    fn row(crates: &'static [Seams]) -> Allowed {
        Allowed { selection: "lib", crates, reason: "a fixture" }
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

    /// The features agree, but only the workspace has a program on `unicode-ident`.
    #[test]
    fn a_build_time_crate_that_a_program_shares_in_the_workspace_alone_is_refused() {
        let below_a_macro = "lib v0.1.0|\n`-- m v1.0.0 (proc-macro)|\n    `-- unicode-ident v1.0.0|\n";
        let shared = format!("{below_a_macro}\nxtask v0.1.0|\n`-- unicode-ident v1.0.0|\n");
        let lib =
            |workspace: &str, selection: &str| check(&BTreeMap::from([("p", parse(workspace)?)]), &[("p", "lib".into(), parse(selection)?)], &[]);
        let error = lib(&shared, below_a_macro).unwrap_err();
        assert!(error.contains("1 leak, 3 crates built again\n    unicode-ident v1.0.0 (build time): no program shares this build"), "{error}");
        assert_eq!(lib(&shared, &shared), Ok(()));
        assert_eq!(lib(below_a_macro, below_a_macro), Ok(()));
        assert!(lib(below_a_macro, &shared).is_err(), "the other way round");
    }

    #[test]
    fn a_build_dependency_and_what_is_below_it_are_build_time_and_the_next_package_is_not() {
        let graph = parse(
            "a v1.0.0|\n|-- b v1.0.0|\n|   |-- c v1.0.0|\n|   [build-dependencies]\n|   `-- cc v1.0.0|\n|       `-- d v1.0.0|\n`-- e v1.0.0|\n    `-- f v1.0.0|\n",
        );
        let host: Vec<(String, bool)> =
            graph.map(|g| g.0.into_keys().map(|((name, used), _)| (name, used != Use::Program)).collect()).unwrap_or_default();
        let expected = [("a", false), ("b", false), ("c", false), ("cc", true), ("d", true), ("e", false), ("f", false)];
        assert_eq!(host, expected.map(|(name, host)| (format!("{name} v1.0.0"), host)));
    }

    #[test]
    fn an_allowed_difference_passes_and_covers_its_own_features_only() {
        assert_eq!(run_check(&alone("std", "full"), &[row(&[("serde", &["alloc"])])]), Ok(()));
        assert!(run_check(&alone("", "full"), &[row(&[("serde", &["alloc"])])]).is_err(), "`std` is missing too");
    }

    /// The leak itself must be reported, not only the row that then matches nothing.
    #[test]
    fn a_row_does_not_cover_the_same_crate_in_another_package() {
        let other = Allowed { selection: "other", ..row(&[("serde", &["alloc"])]) };
        let error = run_check(&alone("std", "full"), &[other]).expect_err("the row is for `other`, the leak is in `lib`");
        assert!(error.contains("p, lib: 1 leak"), "{error}");
    }

    #[test]
    fn a_row_does_not_cover_another_crate_in_its_package() {
        let error = run_check(&alone("std", "full"), &[row(&[("syn", &["alloc"])])]).expect_err("the row is for `syn`, the leak is `serde`");
        assert!(error.contains("p, lib: 1 leak"), "{error}");
    }

    #[test]
    fn a_row_that_matches_nothing_is_refused() {
        let error = run_check(&alone("alloc,std", "full"), &[row(&[("serde", &["alloc"])])]).unwrap_err();
        assert!(error.contains("matches no difference"), "{error}");
    }

    /// A run that got a test feature back, in a row where other crates still differ.
    #[test]
    fn one_crate_of_a_row_that_matches_nothing_is_refused_and_named() {
        let error = run_check(&alone("std", "full"), &[row(&[("serde", &["alloc"]), ("syn", &["full"])])]).unwrap_err();
        assert!(error.contains("ALLOWED row 0 (syn in lib) matches no difference") && !error.contains("(serde in"), "{error}");
    }

    /// A feature that only a dev-dependency names is in the test build and not in the program `cargo xtask` runs, so
    /// a test run would link the running program again.
    #[test]
    fn a_test_feature_the_running_program_lacks_is_refused() {
        let (platform, lib) = ("x86_64-pc-windows-msvc", "lib = { path = \"../lib\"");
        let problem = |dependency: &str| {
            let dir = transit_test_support::TestDir::created("xtask-program-build");
            let write = |path: &str, text: &str| {
                let path = dir.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}");
            write("Cargo.toml", "[workspace]\nresolver = \"3\"\nmembers = [\"lib\", \"xtask\"]\n");
            write(
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"lib\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"xtask\"\nversion = \"0.1.0\"\ndependencies = [\n \"lib\",\n]\n",
            );
            write("lib/Cargo.toml", &package("lib", "[features]\ntest = []\n"));
            write("lib/src/lib.rs", "");
            let dependencies = format!("[dependencies]\n{dependency}\n[dev-dependencies]\n{lib}, features = [\"test\"] }}\n");
            write("xtask/Cargo.toml", &package("xtask", &dependencies));
            write("xtask/src/main.rs", "fn main() {}");
            let packages = ["lib".to_string(), "xtask".to_string()];
            let mut graphs = Vec::new();
            for (edges, selection) in selections(&packages) {
                let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
                cargo.current_dir(dir.path());
                graphs.push((edges, selection.clone(), tree_of(cargo, std::path::Path::new("rustc"), edges, &selection, platform).unwrap()));
            }
            let (_, _, workspace) = graphs.remove(0);
            let program = graphs.into_iter().find(|(edges, ..)| *edges == PROGRAM_BUILD).unwrap().2;
            check(&BTreeMap::from([(platform, workspace)]), &[(platform, PROGRAM_NAME.to_string(), program)], &[])
        };
        let error = problem(&format!("{lib} }}")).unwrap_err();
        assert!(error.contains("the program cargo xtask runs: 1 leak, 2 crates built again\n    lib v0.1.0: without test"), "{error}");
        assert_eq!(problem(&format!("{lib}, features = [\"test\"] }}")), Ok(()));
    }

    #[test]
    fn the_version_names_the_platform_asked_for_as_the_host() {
        let version = "rustc 1.99.1\nhost: x86_64-pc-windows-msvc\nrelease: 1.99.1\n";
        assert_eq!(with_host(version, "aarch64-apple-darwin"), "rustc 1.99.1\nhost: aarch64-apple-darwin\nrelease: 1.99.1\n");
    }

    #[test]
    fn a_compiler_wrapper_is_not_handed_this_program() {
        let mut cargo = Command::new("cargo");
        cargo.env("RUSTC_WRAPPER", "a-cache").env("RUSTC_WORKSPACE_WRAPPER", "another");
        resolve_on(&mut cargo, std::path::Path::new("this"), "p");
        let set = |name: &str| cargo.get_envs().find(|(key, _)| *key == name).and_then(|(_, value)| value).and_then(|v| v.to_str());
        assert_eq!(set("RUSTC_WRAPPER"), Some(""));
        assert_eq!(set("RUSTC_WORKSPACE_WRAPPER"), Some(""));
        assert_eq!((set("RUSTC"), set(HOST)), (Some("this"), Some("p")));
    }

    #[test]
    fn a_listing_that_cannot_be_read_is_an_error() {
        assert!(parse("").is_err());
        assert!(parse("serde v1.0.0\n").is_err(), "no feature list");
        assert!(parse("        `-- serde v1.0.0|std\n").is_err(), "no parent");
    }
}
