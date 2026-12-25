//! `cargo xtask ci` starts a test run, and a test run builds the `xtask` program for its integration tests. That
//! build must leave the running program alone: Windows cannot replace it, and the command fails.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Runs Cargo in the target folder of this test run, with output this test can read, and returns stdout and stderr.
fn cargo(args: &[&str]) -> (String, String) {
    // <target>/<profile>/xtask, or <target>/<platform>/<profile>/xtask when the caller names a platform.
    let folder = Path::new(env!("CARGO_BIN_EXE_xtask")).ancestors().nth(2).unwrap();
    let platform = std::env::var_os("CARGO_BUILD_TARGET");
    let target = if platform.is_some() && platform.as_deref() == folder.file_name() { folder.parent().unwrap() } else { folder };
    let out = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(args)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_VERBOSE", "true")
        .env_remove("CARGO_TERM_QUIET")
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned());
    assert!(out.status.success(), "cargo {} failed ({}):\n{stdout}{stderr}", args.join(" "), out.status);
    (stdout, stderr)
}

/// The program, built the way `cargo xtask` builds it.
fn program() -> PathBuf {
    let (messages, _) = cargo(&["build", "--package", "xtask", "--message-format", "json"]);
    let artifacts = messages.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
    artifacts.filter_map(|artifact| artifact["executable"].as_str().map(PathBuf::from)).next_back().unwrap()
}

/// Runs `cargo xtask` as a contributor does, and lets that program start the test step of `ci`, for this package and
/// without running a test. The program this test run built (`CARGO_BIN_EXE_xtask`) would show nothing: it is the
/// test build already, so Cargo has no reason to replace it.
#[test]
fn a_test_run_started_by_cargo_xtask_leaves_the_running_program_alone() {
    let program = program();
    let state = || (std::fs::read(&program).unwrap(), std::fs::metadata(&program).unwrap().modified().unwrap());
    let (bytes, modified) = state();
    let (_, log) = cargo(&["xtask", "build-own-tests"]);
    assert!(log.contains("Executable "), "the test build ran: {log}");
    let linked = log.lines().find(|line| line.contains("--crate-name xtask ") && line.contains("--crate-type bin "));
    assert_eq!(linked, None, "Cargo built the program again");
    let (bytes_after, modified_after) = state();
    // Where both builds are there already, Cargo only puts the other one in place, and says nothing.
    assert!(bytes == bytes_after, "Cargo replaced {}", program.display());
    // On macOS Cargo copies a finished program into place each time, also the same one.
    if !cfg!(target_os = "macos") {
        assert_eq!(modified, modified_after, "Cargo replaced {}", program.display());
    }
}
