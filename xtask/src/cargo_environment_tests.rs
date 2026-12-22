//! What the checks read from Cargo does not depend on the caller's environment. CI sets
//! `CARGO_TERM_COLOR=always` for every step; a listing in color cannot be parsed.
//!
//! Each test gives a variable to the command it hands the check, never to its own process.

use std::path::Path;
use std::process::Command;

use crate::{feature_leaks, release_features};

/// A workspace without outside dependencies: `transit` and `audio-bench` ship `transit-mix/testing`, and
/// `transit` has one more dependency under a `--cfg` that only `RUSTFLAGS` can give.
fn workspace() -> transit_test_support::TestDir {
    let dir = transit_test_support::TestDir::created("xtask-cargo-environment");
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let mix = "transit-mix = { path = \"../transit-mix\", features = [\"testing\"] }\n";
    let app = format!(
        "[dependencies]\n{mix}audio-bench = {{ path = \"../audio-bench\" }}\n\
         [target.\"cfg(from_rustflags)\".dependencies]\nextra = {{ path = \"../extra\" }}\n"
    );
    let bench = format!("[dependencies]\n{mix}");
    let packages = [("audio-bench", bench.as_str()), ("extra", ""), ("transit", &app), ("transit-mix", "[features]\ntesting = []\n")];
    for (name, rest) in packages {
        write(&format!("{name}/Cargo.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}"));
        write(&format!("{name}/src/lib.rs"), "");
    }
    write("Cargo.toml", "[workspace]\nresolver = \"3\"\nmembers = [\"audio-bench\", \"extra\", \"transit\", \"transit-mix\"]\n");
    let package = |name: &str, dependencies: &str| format!("[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n{dependencies}\n");
    let lock = [
        "version = 4\n\n".to_string(),
        package("audio-bench", "dependencies = [\n \"transit-mix\",\n]\n"),
        package("extra", ""),
        package("transit", "dependencies = [\n \"audio-bench\",\n \"extra\",\n \"transit-mix\",\n]\n"),
        package("transit-mix", ""),
    ];
    write("Cargo.lock", &lock.concat());
    dir
}

/// `cargo` in `dir`, called from an environment with `variable`.
fn cargo(dir: &Path, variable: (&str, &str)) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(dir).env(variable.0, variable.1);
    command
}

const NOTHING: (&str, &str) = ("XTASK_TEST_NOTHING", "");
const ENVIRONMENT: &[(&str, &str)] = &[
    ("CARGO_TERM_COLOR", "always"),
    ("CARGO_TERM_QUIET", "true"),
    ("CARGO_TERM_VERBOSE", "true"),
    ("CARGO_TERM_UNICODE", "true"),
    ("CARGO_BUILD_TARGET", "aarch64-apple-darwin"),
    ("CARGO_INCREMENTAL", "0"),
    ("RUSTFLAGS", "--cfg from_rustflags"),
    ("CARGO_ENCODED_RUSTFLAGS", "--cfg\u{1f}from_rustflags"),
    ("CARGO_BUILD_RUSTFLAGS", "--cfg from_rustflags"),
];

#[test]
fn feature_leaks_reads_the_same_graph_in_any_environment() {
    let dir = workspace();
    for platform in feature_leaks::PLATFORMS {
        for selection in [&["--workspace"][..], &["-p", "transit"]] {
            let read = |variable| feature_leaks::tree(cargo(dir.path(), variable), Path::new("rustc"), selection, platform);
            let expected = read(NOTHING).unwrap();
            assert!(format!("{expected:?}").contains("testing"), "{expected:?}");
            for &variable in ENVIRONMENT {
                assert_eq!(read(variable).as_ref(), Ok(&expected), "{variable:?}, {selection:?} on {platform}");
            }
        }
    }
}

#[test]
fn release_features_refuses_the_same_lines_in_any_environment() {
    let dir = workspace();
    let check = |variable| release_features::run(|| cargo(dir.path(), variable)).unwrap_err();
    let expected = check(NOTHING);
    let lines: Vec<&str> = expected.lines().skip(1).collect();
    assert_eq!(lines, ["transit: transit-mix feature \"testing\"", "audio-bench: transit-mix feature \"testing\""], "each once");
    for &variable in ENVIRONMENT {
        assert_eq!(check(variable), expected, "{variable:?}");
    }
}

#[test]
fn a_command_that_is_read_does_not_take_the_callers_target() {
    let mut command = Command::new("cargo");
    command.env("CARGO_BUILD_TARGET", "aarch64-apple-darwin");
    let target = crate::for_reading(&mut command).get_envs().find(|(key, _)| *key == "CARGO_BUILD_TARGET");
    assert_eq!(target.map(|(_, value)| value), Some(None), "removed for the command, not only left unset");
}
