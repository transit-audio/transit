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

use std::process::Command;

/// The packages whose binaries ship (the release workflow builds these).
pub const SHIPPED: &[&str] = &["transit", "audio-bench"];

/// The names the workspace's crates give the features their tests turn on.
pub const TEST_ONLY: &[&str] = &["testing", "test-bindings", "test-hooks", "oracle", "fake"];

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

#[cfg(test)]
mod tests {
    use super::*;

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
