//! Part of `cargo xtask layers` (#365): the shipped programs are never built with a test-only
//! feature. In a build with a plug-in host's `test-hooks`, the VST3 and CLAP hosts scan only the
//! folders a test registers, never the machine's plug-in folders: a release binary built that way
//! would find no plug-ins at all. The other test-only features add seams, records and probes that no
//! user should run. Dev-dependencies turn them on for test builds only; a normal or build dependency
//! that names one (or a build that unifies test features into a release binary) is what this check
//! stops.
//!
//! It reads `cargo tree` over normal and build edges only, with features, for every shipped package,
//! with every feature of its own, and for every target at once (so for each platform's graph and
//! more), and refuses any line that activates one of [`TEST_ONLY`].
//!
//! [`publication`] looks once more at one outside crate, [`PUBLICATION`], in the app as it ships: it must
//! be there, and without its test stops. The scan above would pass if the crate were renamed or its rows
//! were never listed.

use std::process::Command;

/// The packages whose binaries ship (the release workflow builds these).
pub const SHIPPED: &[&str] = &["transit", "audio-bench"];

/// The names the workspace's crates give the features their tests turn on.
pub const TEST_ONLY: &[&str] = &["testing", "test-bindings", "test-hooks", "publish-test-hooks", "oracle", "fake"];

/// The library whose snapshot the audio callback reads. With its [`TEST_STOPS`] its publication is not
/// the shipped one, and a callback of a test can block inside it.
const PUBLICATION: &str = "transit-realtime-publish";
const TEST_STOPS: &str = "test-hooks";

/// The lines of `tree` (a `cargo tree -e normal,build,features --prefix none` listing) that activate
/// a test-only feature of a workspace crate, deduplicated, in order.
#[must_use]
pub fn offending(tree: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in tree.lines().map(|l| l.trim().trim_end_matches(" (*)")) {
        let hit = line
            .split_once(" feature \"")
            .and_then(|(package, rest)| Some((package, rest.split_once('"')?.0)))
            .is_some_and(|(package, feature)| (package.starts_with("transit") || SHIPPED.contains(&package)) && TEST_ONLY.contains(&feature));
        if hit && !found.iter().any(|f| f == line) {
            found.push(line.to_string());
        }
    }
    found
}

/// Runs the check over [`SHIPPED`] with `cargo` (a command at the workspace root).
pub fn run(cargo: impl Fn() -> Command) -> Result<(), String> {
    let mut problems = Vec::new();
    for package in SHIPPED {
        let out = crate::for_reading(&mut cargo())
            .args(["tree", "--locked", "-p", package, "--all-features", "-e", "normal,build,features", "--target", "all", "--prefix", "none"])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("cargo tree -p {package} failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        for line in offending(&String::from_utf8_lossy(&out.stdout)) {
            problems.push(format!("{package}: {line}"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "release-features: a shipped program would be built with a test-only feature (with a plug-in host's `test-hooks`, its scans would skip \
             the machine's plug-in folders):\n{}",
            problems.join("\n")
        ))
    }
}

/// Checks [`PUBLICATION`] in the app with its default features, as the release builds it, with `cargo` (a
/// command at the workspace root): at least one row, and none with [`TEST_STOPS`].
pub fn publication(mut cargo: Command) -> Result<(), String> {
    let out = crate::for_reading(&mut cargo)
        .args(["tree", "--locked", "-e", "normal,build", "--no-dedupe", "--prefix", "none", "-f", "{p}|{f}", "-p", "transit"])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("release-features: cargo tree -p transit failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let listing = String::from_utf8_lossy(&out.stdout);
    let mut rows = listing.lines().filter(|row| row.split(' ').next() == Some(PUBLICATION)).peekable();
    if rows.peek().is_none() {
        return Err(format!("release-features: {PUBLICATION} is not in the app's dependencies (renamed or removed? correct this check)"));
    }
    let stopped = |row: &&str| row.rsplit_once('|').is_none_or(|(_, features)| features.split(',').any(|f| f.trim() == TEST_STOPS));
    match rows.find(stopped) {
        Some(row) => Err(format!("release-features: the app would be built with the test stops of its publication library: {row}")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A workspace with the app, playback and the publication library, whose stops playback forwards as
    /// it does here. `app` is the rest of the app's manifest, `playback` playback's dependencies.
    fn check(app: &str, playback: &str) -> Result<(), String> {
        let dir = transit_test_support::TestDir::created("xtask-publication");
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let forwarding = if playback.is_empty() {
            String::new()
        } else {
            format!("[dependencies]\n{playback}\n[features]\nstops = [\"{PUBLICATION}/{TEST_STOPS}\"]\n")
        };
        let library = format!("[features]\narc = []\n{TEST_STOPS} = []\n");
        for (name, rest) in [("transit", app), ("transit-playback", &forwarding), (PUBLICATION, &library)] {
            write(&format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}"));
            write(&format!("{name}/src/lib.rs"), "");
        }
        write("Cargo.toml", &format!("[workspace]\nresolver = \"3\"\nmembers = [\"transit\", \"transit-playback\", \"{PUBLICATION}\"]\n"));
        let package = |name: &str, dependency: &str| {
            let dependencies = if dependency.is_empty() { String::new() } else { format!("dependencies = [\n \"{dependency}\",\n]\n") };
            format!("[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n{dependencies}\n")
        };
        let lock = [
            package("transit", if app.is_empty() { "" } else { "transit-playback" }),
            package("transit-playback", if playback.is_empty() { "" } else { PUBLICATION }),
            package(PUBLICATION, ""),
        ];
        write("Cargo.lock", &format!("version = 4\n\n{}", lock.concat()));
        let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        cargo.current_dir(dir.path());
        publication(cargo)
    }

    const LIBRARY: &str = "transit-realtime-publish = { path = \"../transit-realtime-publish\", features = [\"arc\"] }";
    const PLAIN: &str = "transit-playback = { path = \"../transit-playback\" }\n";
    const FORWARDING: &str = "transit-playback = { path = \"../transit-playback\", features = [\"stops\"] }\n";

    /// The feature gets there as it would by mistake: a dependency of the app names playback's own
    /// feature, and Cargo's resolution turns the library's on. No command line names one.
    #[test]
    fn the_publication_librarys_stops_are_refused_through_a_forwarding_edge() {
        assert_eq!(check(&format!("[dependencies]\n{PLAIN}"), LIBRARY), Ok(()), "the feature exists and is off");
        for edge in ["dependencies", "build-dependencies"] {
            let error = check(&format!("[{edge}]\n{FORWARDING}"), LIBRARY).unwrap_err();
            assert!(error.contains("test stops") && error.contains("|arc,test-hooks"), "{edge}: {error}");
        }
        let default = format!("[features]\ndefault = [\"transit-playback/stops\"]\n[dependencies]\n{PLAIN}");
        assert!(check(&default, LIBRARY).is_err_and(|e| e.contains("test stops")), "a default feature of the app");
        let tests_only = format!("[dependencies]\n{PLAIN}[dev-dependencies]\n{FORWARDING}");
        assert_eq!(check(&tests_only, LIBRARY), Ok(()), "a dev-dependency is in no shipped program");
    }

    #[test]
    fn an_app_without_the_publication_library_is_refused() {
        let error = check(&format!("[dependencies]\n{PLAIN}"), "").unwrap_err();
        assert!(error.contains("is not in the app's dependencies"), "{error}");
    }

    #[test]
    fn a_tree_cargo_cannot_list_is_refused() {
        let error = check("[dependencies]\nno-such-crate = { path = \"../no-such-crate\" }\n", LIBRARY).unwrap_err();
        assert!(error.contains("cargo tree -p transit failed"), "{error}");
    }

    #[test]
    fn a_test_only_feature_of_a_workspace_crate_is_refused_and_others_are_not() {
        let tree = "transit v0.7.6 (E:/transit/apps/transit)\n\
                    transit-vst3-host feature \"default\"\n\
                    transit-vst3-host v0.7.6 (E:/transit/crates/vst3-host)\n\
                    transit-playback feature \"native-jack\"\n\
                    another-crate feature \"testing\"\n";
        assert!(offending(tree).is_empty(), "no test-only feature of ours");
        for feature in TEST_ONLY {
            let line = format!("transit-mix feature \"{feature}\"");
            assert_eq!(offending(&format!("{tree}{line} (*)\n{line}\n")), vec![line.clone()], "each once");
        }
    }
}
