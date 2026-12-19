//! Part of `cargo xtask layers` (#365): the shipped programs are never built with a plug-in host's
//! `test-hooks` feature. In a build with the hooks, the VST3 and CLAP hosts scan only the folders a
//! test registers, never the machine's plug-in folders: a release binary built that way would find
//! no plug-ins at all. Dev-dependencies turn the feature on for test builds only; a normal
//! dependency that names it (or a build that unifies test features into a release binary) is what
//! this check stops.
//!
//! It reads `cargo tree` over normal edges only, with features, for every shipped package and every
//! target, and refuses any line that activates a host's `test-hooks`.

use std::process::Command;

/// The packages whose binaries ship (the release workflow builds these).
pub const SHIPPED: &[&str] = &["transit", "audio-bench"];

/// The host crates whose `test-hooks` restrict plug-in scans to the tests' folders.
pub const HOSTS: &[&str] = &["transit-vst3-host", "transit-clap-host"];

/// The crates whose `clock-follow-rig` feature makes a rig build (clock follow slice 1, #733): never
/// enabled by a shipped program's normal dependencies.
pub const RIG: &[&str] = &["transit", "transit-ui-studio", "transit-playback", "transit-model"];

/// The lines of `tree` (a `cargo tree -e normal,features --prefix none` listing) that activate a
/// host's `test-hooks` or the rig switch ([`RIG`]), deduplicated, in order.
#[must_use]
pub fn offending(tree: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in tree.lines().map(str::trim) {
        let hit = HOSTS.iter().any(|h| line.starts_with(&format!("{h} feature \"test-hooks\"")))
            || RIG.iter().any(|c| line.starts_with(&format!("{c} feature \"clock-follow-rig\"")));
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
        let out = cargo()
            .args(["tree", "--locked", "-p", package, "-e", "normal,features", "--target", "all", "--prefix", "none"])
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
            "release-features: a shipped program would be built with a plug-in host's test hooks (its scans would skip the machine's plug-in folders) or with the rig-only clock-follow-rig switch:\n{}",
            problems.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_test_hooks_line_is_refused_and_others_are_not() {
        let tree = "transit v0.7.6 (E:/transit/apps/transit)\n\
                    transit-vst3-host feature \"default\"\n\
                    transit-vst3-host v0.7.6 (E:/transit/crates/vst3-host)\n\
                    transit-playback feature \"test-hooks\"\n\
                    transit-host-common feature \"test-hooks\"\n";
        assert!(offending(tree).is_empty(), "only the hosts' own test-hooks restrict scans");
        let bad = format!(
            "{tree}transit-clap-host feature \"test-hooks\"\ntransit-vst3-host feature \"test-hooks\"\ntransit-clap-host feature \"test-hooks\"\n"
        );
        assert_eq!(offending(&bad), vec!["transit-clap-host feature \"test-hooks\"", "transit-vst3-host feature \"test-hooks\""]);
        let rig = format!("{tree}transit-model feature \"clock-follow-rig\"\n");
        assert_eq!(offending(&rig), vec!["transit-model feature \"clock-follow-rig\""], "a rig build never ships");
    }

    #[test]
    fn the_rig_switch_in_a_shipped_feature_set_is_refused() {
        let tree = "transit v0.7.6 (E:/transit/apps/transit)\ntransit-model feature \"default\"\n";
        assert!(offending(tree).is_empty());
        let bad = format!("{tree}transit-model feature \"clock-follow-rig\"\n");
        assert_eq!(offending(&bad), vec!["transit-model feature \"clock-follow-rig\""]);
    }
}
