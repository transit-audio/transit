//! Part of `cargo xtask layers` (#365): the shipped programs are never built with a test-only
//! feature. In a build with a plug-in host's `test-hooks`, the VST3 and CLAP hosts scan only the
//! folders a test registers, never the machine's plug-in folders: a release binary built that way
//! would find no plug-ins at all. The other test-only features add seams, records and probes that no
//! user should run. Dev-dependencies turn them on for test builds only; a normal or build dependency
//! that names one (or a build that unifies test features into a release binary) is what this check
//! stops.
//!
//! [`run`] reads `cargo tree` over normal and build edges only, with features, for every shipped package
//! by itself, with every feature of its own, and for every target at once (so for each platform's graph
//! and more), and refuses any line that activates one of [`TEST_ONLY`]. Cargo prints such a line for a
//! feature that a dependency's entry names. It prints none for what the package's own `[features]` table
//! forwards (`native-jack = ["transit-playback/native-jack"]`), so a test-only feature forwarded there
//! passes this scan.
//!
//! [`publication`] does see that, for one outside crate: [`PUBLICATION`] must be below each shipped
//! program, and never with its test stops. It reads the features each crate is resolved with, for the
//! shipped programs together, as the release builds them, with every feature of theirs and for every
//! target.
//!
//! Neither sees what is in no manifest of theirs: a dependency's feature that only a command line turns
//! on, or one that a package which does not ship turns on in a build of the whole workspace.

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

/// Checks [`PUBLICATION`] in the [`SHIPPED`] programs, resolved together with all their features and for
/// every target, with `cargo` (a command at the workspace root): at least one row below each, and none
/// with [`TEST_STOPS`]. Nothing is built.
pub fn publication(mut cargo: Command) -> Result<(), String> {
    let out = crate::for_reading(&mut cargo)
        .args(["tree", "--locked", "-e", "normal,build", "--no-dedupe", "--prefix", "depth", "-f", "{p}|{f}", "--all-features", "--target", "all"])
        .args(SHIPPED.iter().flat_map(|package| ["-p", package]))
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(format!("release-features: cargo tree -p transit failed (asked for with {}): {}", SHIPPED.join(", "), error.trim()));
    }
    let listing = String::from_utf8_lossy(&out.stdout);
    let (mut program, mut rows) = ("", Vec::new());
    for line in listing.lines() {
        // The depth stands right before the name; a program's own row has depth 0.
        let row = line.trim_start_matches(|c: char| c.is_ascii_digit());
        let name = row.split(' ').next().unwrap_or_default();
        if line.strip_prefix('0') == Some(row) {
            program = name;
        } else if name == PUBLICATION {
            rows.push((program, row));
        }
    }
    for package in SHIPPED {
        if !rows.iter().any(|(program, _)| program == package) {
            let whose = if *package == "transit" { "the app" } else { package };
            return Err(format!("release-features: {PUBLICATION} is not in {whose}'s dependencies (renamed or removed? correct this check)"));
        }
    }
    let stopped = |row: &str| row.rsplit_once('|').is_none_or(|(_, features)| features.split(',').any(|f| f.trim() == TEST_STOPS));
    match rows.iter().find(|(_, row)| stopped(row)) {
        // No program is named: they are resolved together, so the row is the same below each, whichever turned it on.
        Some((_, row)) => Err(format!(
            "release-features: the shipped programs would be built with the test stops of their publication library (remove the dependency entry or \
             the forwarded feature, in any manifest of theirs, that turns `{TEST_STOPS}` on): {row}"
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(app: &str, playback: &str) -> Result<(), String> {
        check_with(app, &format!("[dependencies]\n{PLAIN}"), playback)
    }

    /// A workspace with the app, `audio-bench`, playback and the publication library, whose stops playback
    /// forwards as it does here. `app` and `bench` are the rest of those manifests, `playback` playback's
    /// dependencies.
    fn check_with(app: &str, bench: &str, playback: &str) -> Result<(), String> {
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
        for (name, rest) in [("audio-bench", bench), ("transit", app), ("transit-playback", &forwarding), (PUBLICATION, &library)] {
            write(&format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}"));
            write(&format!("{name}/src/lib.rs"), "");
        }
        let members = format!("\"audio-bench\", \"transit\", \"transit-playback\", \"{PUBLICATION}\"");
        write("Cargo.toml", &format!("[workspace]\nresolver = \"3\"\nmembers = [{members}]\n"));
        let package = |name: &str, dependency: &str| {
            let dependencies = if dependency.is_empty() { String::new() } else { format!("dependencies = [\n \"{dependency}\",\n]\n") };
            format!("[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n{dependencies}\n")
        };
        let lock = [
            package("audio-bench", if bench.is_empty() { "" } else { "transit-playback" }),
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

    /// The app's own feature table forwards playback's feature, from a feature that is off by default: the
    /// Linux release turns `native-jack` on. [`run`] does not see it, whatever features it asks for.
    #[test]
    fn the_publication_librarys_stops_are_refused_through_the_apps_own_feature_table() {
        for feature in ["native-jack", "another"] {
            let app = format!("[features]\n{feature} = [\"transit-playback/stops\"]\n[dependencies]\n{PLAIN}");
            let error = check(&app, LIBRARY).unwrap_err();
            assert!(error.contains("test stops") && error.contains("|arc,test-hooks"), "{feature}: {error}");
        }
    }

    /// An edge of the other shipped program, which the release builds with the app, and edges for one
    /// platform, of which at least one is not the platform this runs on.
    #[test]
    fn the_publication_librarys_stops_are_refused_in_every_shipped_program_and_for_every_target() {
        let plain = format!("[dependencies]\n{PLAIN}");
        let error = check_with(&plain, &format!("[dependencies]\n{FORWARDING}"), LIBRARY).unwrap_err();
        assert!(error.contains("test stops"), "{error}");
        for system in ["macos", "windows"] {
            let app = format!("[target.'cfg(target_os = \"{system}\")'.dependencies]\n{FORWARDING}");
            let error = check(&app, LIBRARY).unwrap_err();
            assert!(error.contains("test stops"), "{system}: {error}");
        }
    }

    #[test]
    fn an_app_without_the_publication_library_is_refused() {
        let error = check(&format!("[dependencies]\n{PLAIN}"), "").unwrap_err();
        assert!(error.contains("is not in the app's dependencies"), "{error}");
    }

    /// The other program's row does not stand for the one that is missing.
    #[test]
    fn one_shipped_program_without_the_publication_library_is_refused_and_named() {
        let plain = format!("[dependencies]\n{PLAIN}");
        let error = check_with("", &plain, LIBRARY).unwrap_err();
        assert!(error.contains("is not in the app's dependencies"), "{error}");
        let error = check_with(&plain, "", LIBRARY).unwrap_err();
        assert!(error.contains("is not in audio-bench's dependencies"), "{error}");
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
