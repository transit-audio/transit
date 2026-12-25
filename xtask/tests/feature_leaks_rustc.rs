//! `cargo xtask feature-leaks` names the xtask program as Cargo's `rustc`: what it answers then.

use std::process::Command;

const MAC: &str = "aarch64-apple-darwin";

/// What the program prints as `rustc` on a machine of `platform`.
fn answer(platform: &str, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_xtask")).env("XTASK_FEATURE_LEAKS_HOST", platform).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn as_rustc_it_names_the_platform_as_the_host_and_answers_about_it() {
    let version = answer(MAC, &["-vV"]);
    assert!(version.starts_with("rustc 1.") && version.contains("\nhost: aarch64-apple-darwin\n") && version.contains("\nrelease: "), "{version}");
    let cfg = answer(MAC, &["--print", "cfg"]);
    assert!(cfg.contains("target_os=\"macos\"") && cfg.contains("target_arch=\"aarch64\""), "{cfg}");
}

#[test]
fn as_rustc_it_answers_about_the_target_it_is_asked_about() {
    let cfg = answer(MAC, &["--print", "cfg", "--target", "x86_64-unknown-linux-gnu"]);
    assert!(cfg.contains("target_os=\"linux\"") && !cfg.contains("macos"), "{cfg}");
}

#[test]
fn as_rustc_it_fails_when_rustc_does() {
    let out = Command::new(env!("CARGO_BIN_EXE_xtask")).env("XTASK_FEATURE_LEAKS_HOST", MAC).arg("--no-such-option").output().unwrap();
    assert!(!out.status.success());
}
