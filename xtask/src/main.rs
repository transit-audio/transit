//! `cargo xtask <ci|layers|file-size|temp-dirs|assets|timing|rt-targets|audio-bench|ico|help|indexes|feature-leaks|ci-filters|follow-read>` — repository gates.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod ci_path_filters;
mod doc_links;
mod feature_leaks;
mod file_size;
mod follow_read;
mod help;
mod ico;
mod indexes;
mod release_features;
mod temp_dirs;
mod testing_only;
mod timing;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

/// The repository root, resolved at run time so a binary shared across checkouts
/// (one `CARGO_TARGET_DIR`) gates the checkout it is run from (#150).
fn root() -> PathBuf {
    let fallback = Path::new(env!("CARGO_MANIFEST_DIR")).parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    resolve_root(std::env::var_os("CARGO_MANIFEST_DIR"), std::env::current_dir().ok(), fallback)
}

/// `manifest_dir` is the xtask package directory cargo sets for `cargo run`; otherwise walk up from `cwd`
/// to the nearest `Cargo.toml` with a `[workspace]` table; otherwise the compile-time `fallback`, with a warning.
fn resolve_root(manifest_dir: Option<std::ffi::OsString>, cwd: Option<PathBuf>, fallback: PathBuf) -> PathBuf {
    if let Some(parent) = manifest_dir.as_ref().and_then(|dir| Path::new(dir).parent()) {
        return parent.to_path_buf();
    }
    if let Some(found) = cwd.as_deref().and_then(|cwd| cwd.ancestors().find(|dir| has_workspace_table(dir))) {
        return found.to_path_buf();
    }
    eprintln!("xtask: warning: could not find the workspace root at run time; using the compile-time root {}", fallback.display());
    fallback
}

fn has_workspace_table(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml")) else { return false };
    text.parse::<toml::Table>().is_ok_and(|table| table.contains_key("workspace"))
}

/// Every gate prints its root first, so a wrong checkout is visible in logs.
fn announce(gate: &str) {
    println!("{gate}: root {}", root().display().to_string().replace(std::path::MAIN_SEPARATOR, "/"));
}

fn cargo_command() -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(root());
    command
}

/// `cargo`, for a command whose output this program reads: it says how to print and what to resolve,
/// instead of what the caller's environment asks for. CI colors the output of every Cargo command
/// (`CARGO_TERM_COLOR`), tree lines and `(*)` marks included, and `CARGO_BUILD_TARGET` changes what
/// `cargo tree --target all` lists.
fn for_reading(cargo: &mut Command) -> &mut Command {
    cargo.env("CARGO_TERM_COLOR", "never").env_remove("CARGO_BUILD_TARGET")
}

fn cargo(args: &[&str]) -> Result<(), String> {
    let st = cargo_command().args(args).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("cargo {} failed ({st})", args.join(" "))) }
}

/// Full package names avoid treating a new transit crate as an inherited SoundCraft crate.
/// Same-layer edges are permitted (docs/contributing/knowledge/layering.md).
const LAYERS: &[(&str, u8)] = &[
    ("transit-time", 0),
    ("transit-rt", 0),
    ("transit-audio-io", 0),
    ("transit-opus", 0),
    ("transit-audio-backend", 0),
    ("transit-audio-wasapi", 0),
    ("transit-audio-asio", 0),
    ("transit-audio-jack", 0),
    ("transit-midi-io", 0),
    ("transit-midi", 0),
    ("transit-math", 0),
    ("transit-state-record", 0),
    ("transit-dsp", 1),
    ("transit-macro-osc", 1),
    ("transit-instrument-core", 1),
    ("transit-sampler-core", 1),
    ("transit-parametric-eq", 1),
    ("transit-multiband-dynamics", 1),
    ("transit-resample", 1),
    ("transit-resonator", 1),
    ("transit-modal-voice", 1),
    ("transit-granular", 1),
    ("transit-texture", 1),
    ("transit-modulator", 1),
    ("transit-random-sequencer", 1),
    ("transit-host-common", 1),
    ("transit-clap-host", 1),
    ("transit-vst3-host", 1),
    ("transit-au-host", 1),
    ("transit-plugin-host", 1),
    ("transit-model", 2),
    ("transit-mix", 3),
    ("transit-engine", 4),
    ("transit-playback", 4),
    ("transit-automation", 5),
    ("transit-ui-studio", 6),
];
/// Standalone crates have no workspace dependencies (dev-dependencies excepted) apart from the
/// `FOUNDATION` crates, and the testing-only codec as the `TESTING_ONLY` check allows it.
/// transit-audio-io left the list with #238: it takes the Opus codec from transit-opus (L0, ADR 0048).
const STANDALONE: &[&str] = &[
    "transit-time",
    "transit-math",
    "transit-state-record",
    "transit-opus",
    "transit-audio-backend",
    "transit-midi-io",
    "transit-midi",
    "transit-macro-osc",
    "transit-instrument-core",
    "transit-parametric-eq",
    "transit-multiband-dynamics",
    "transit-resample",
    "transit-resonator",
    "transit-granular",
    "transit-texture",
    "transit-modulator",
    "transit-random-sequencer",
];
/// Foundation crates a standalone crate may still depend on: the portable math seam, the only place a
/// rendered crate may get a transcendental function (ADR 0055, 2.1). Itself standalone.
const FOUNDATION: &[&str] = &["transit-math"];
// The image crate encodes screenshots (PNG); it is not a UI-only dependency.
const UI_CRATES: &[&str] = &["egui", "eframe", "winit", "rfd", "egui-wgpu", "egui_glow", "egui_extras", "resvg", "wgpu"];
// audio-bench is an app over playback and the native backends, not an engine layer.
const EXEMPT: &[&str] = &["transit-cli", "transit", "xtask", "audio-bench"];
/// Manifest exceptions to the workspace unsafe forbid (ADR 0013 and its amendments; the oracle's FFI
/// module per ADR 0033; the libopus FFI module of transit-opus per ADR 0048).
const UNSAFE_ALLOWED: &[&str] = &[
    "transit-rt",
    "transit-audio-wasapi",
    "transit-audio-asio",
    "transit-audio-jack",
    "transit-clap-host",
    "transit-vst3-host",
    "transit-au-host",
    "transit-macro-osc-oracle",
    "transit-opus",
];
/// Dev-only crates (ADR 0033: the C++ null-test oracle; `transit-test-support`, the test scratch folders, #497). No package, apps included, may take one as a
/// normal or build dependency, so none can be linked into a shipped binary; a dev-dependency is
/// allowed. They are outside the layer order.
const DEV_ONLY: &[&str] = &["transit-macro-osc-oracle", "transit-test-support"];

/// Parse Cargo's string and table lint forms, including workspace inheritance.
fn opts_out_of_forbid(manifest: &str) -> Result<bool, String> {
    let manifest: toml::Value = toml::from_str(manifest).map_err(|e| format!("invalid manifest: {e}"))?;
    let lints = manifest.get("lints");
    if lints.and_then(|v| v.get("workspace")).and_then(toml::Value::as_bool) == Some(true) {
        return Ok(false);
    }
    let lint = lints.and_then(|v| v.get("rust")).and_then(|v| v.get("unsafe_code"));
    let level = lint.and_then(|v| v.as_str().or_else(|| v.get("level").and_then(toml::Value::as_str)));
    Ok(level != Some("forbid"))
}

#[derive(serde::Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(serde::Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    /// The package's features map (for the `TESTING_ONLY` check).
    #[serde(default)]
    features: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(serde::Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    #[serde(default)]
    optional: bool,
    /// The dependency's key when the manifest renames it.
    #[serde(default)]
    rename: Option<String>,
    /// The features the dependency requests.
    #[serde(default)]
    features: Vec<String>,
    #[serde(default = "yes")]
    uses_default_features: bool,
}

fn yes() -> bool {
    true
}

fn metadata_output(out: Output) -> Result<Metadata, String> {
    if !out.status.success() {
        return Err(format!("cargo metadata failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    let metadata: Metadata = serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    if metadata.packages.is_empty() {
        return Err("cargo metadata returned no packages".into());
    }
    Ok(metadata)
}

fn check_layers(metadata: &Metadata, read_manifest: impl Fn(&Path) -> Result<String, String>) -> Result<(), String> {
    let mut problems = Vec::new();
    let testing = testing_only::activating(metadata);
    for p in &metadata.packages {
        let name = p.name.as_str();
        if name.is_empty() || p.manifest_path.as_os_str().is_empty() {
            return Err("cargo metadata: empty package name or manifest path".into());
        }
        let manifest = read_manifest(&p.manifest_path).map_err(|e| format!("{}: {e}", p.manifest_path.display()))?;
        // Exempt crates are exempt from layering, not from the unsafe policy.
        if opts_out_of_forbid(&manifest).map_err(|e| format!("{name}: {e}"))? && !UNSAFE_ALLOWED.contains(&name) {
            problems.push(format!("{name}: opts out of unsafe_code = forbid but is not in the xtask unsafe allowlist"));
        }
        // Before the exempt and dev-only exits: it binds every package (ADR 0029, #742).
        testing_only::check_package(p, &testing, &mut problems);
        for d in &p.dependencies {
            if DEV_ONLY.contains(&d.name.as_str()) && d.kind.as_deref() != Some("dev") {
                problems.push(format!("{name} depends on the dev-only crate {} (only a dev-dependency is allowed)", d.name));
            }
        }
        if EXEMPT.contains(&name) || DEV_ONLY.contains(&name) {
            continue;
        }
        let Some(&(_, layer)) = LAYERS.iter().find(|(n, _)| *n == name) else {
            problems.push(format!("{name}: not registered in xtask LAYERS"));
            continue;
        };
        for d in &p.dependencies {
            let dn = d.name.as_str();
            if dn.is_empty() || !matches!(d.kind.as_deref(), None | Some("normal" | "build" | "dev")) {
                return Err(format!("{name}: invalid dependency name or kind"));
            }
            if d.kind.as_deref() == Some("dev") {
                continue;
            }
            if UI_CRATES.contains(&dn) && layer < 6 {
                problems.push(format!("{name} (L{layer}) depends on UI crate {dn}"));
            }
            if metadata.packages.iter().any(|p| p.name == dn) {
                // The testing-only codec is the `TESTING_ONLY` check's to judge.
                if STANDALONE.contains(&name) && !FOUNDATION.contains(&dn) && !testing_only::TESTING_ONLY.contains(&dn) {
                    problems.push(format!("{name} is standalone but depends on {dn}"));
                }
                if let Some(&(_, dl)) = LAYERS.iter().find(|(n, _)| *n == dn) {
                    if dl > layer {
                        problems.push(format!("{name} (L{layer}) depends upward on {dn} (L{dl})"));
                    }
                } else {
                    problems.push(format!("{name} depends on workspace app or unregistered crate {dn}"));
                }
            }
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
}

/// Allowlisted crates whose `unsafe` is confined to one module by a crate-root `deny` (ADR 0048):
/// the crate directory and the module. The manifest check cannot see inside a package.
const UNSAFE_MODULES: &[(&str, &str)] = &[("crates/opus", "ffi")];

/// `lib` (the crate root) denies `unsafe_code`, and `sources` (every `.rs` file of the crate, root
/// included) hold exactly one `allow(unsafe_code)`: the line before `mod <module>;` in the root.
fn check_unsafe_module(lib: &str, sources: &[String], module: &str) -> Result<(), String> {
    if !lib.lines().any(|l| l.trim() == "#![deny(unsafe_code)]") {
        return Err("the crate root does not carry #![deny(unsafe_code)]".into());
    }
    let allows: usize = sources.iter().map(|s| s.matches("allow(unsafe_code)").count()).sum();
    let lines: Vec<&str> = lib.lines().map(str::trim).collect();
    let paired = lines.windows(2).any(|w| w[0] == "#[allow(unsafe_code)]" && w[1] == format!("mod {module};"));
    if allows != 1 || !paired {
        return Err(format!("allow(unsafe_code) appears {allows} times; it may appear once, on `mod {module};` in the crate root"));
    }
    Ok(())
}

fn unsafe_modules(root: &Path) -> Result<(), String> {
    for (dir, module) in UNSAFE_MODULES {
        let src = root.join(dir).join("src");
        let lib = std::fs::read_to_string(src.join("lib.rs")).map_err(|e| format!("{dir}: {e}"))?;
        let mut files = Vec::new();
        help::rust_files(&src, &mut files);
        let sources = files.iter().map(std::fs::read_to_string).collect::<Result<Vec<_>, _>>().map_err(|e| format!("{dir}: {e}"))?;
        check_unsafe_module(&lib, &sources, module).map_err(|e| format!("{dir}: {e}"))?;
    }
    Ok(())
}

/// The workspace's packages, with their manifests' dependencies.
fn workspace_metadata() -> Result<Metadata, String> {
    let out =
        for_reading(&mut cargo_command()).args(["metadata", "--locked", "--format-version", "1", "--no-deps"]).output().map_err(|e| e.to_string())?;
    metadata_output(out)
}

fn feature_leaks() -> Result<(), String> {
    let packages: Vec<String> = workspace_metadata()?.packages.into_iter().map(|p| p.name).collect();
    feature_leaks::run(&packages, cargo_command)
}

fn layers() -> Result<(), String> {
    let metadata = workspace_metadata()?;
    check_layers(&metadata, |path| std::fs::read_to_string(path).map_err(|e| e.to_string()))?;
    unsafe_modules(&root())?;
    file_size::run(&root())?;
    temp_dirs::run(&root())?;
    release_features::run(cargo_command)?;
    release_features::publication(cargo_command())?;
    println!("layers: ok");
    Ok(())
}

const ASSET_EXT: &[&str] =
    &["png", "jpg", "jpeg", "svg", "ico", "icns", "ttf", "otf", "ttc", "woff", "woff2", "wav", "aif", "aiff", "flac", "mp3", "ogg", "gif", "webp"];

fn assets() -> Result<(), String> {
    let out = Command::new("git")
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .current_dir(root())
        .output()
        .map_err(|e| e.to_string())?;
    let files = String::from_utf8_lossy(&out.stdout).to_string();
    let attribution = std::fs::read_to_string(root().join("ATTRIBUTION.md")).map_err(|e| format!("ATTRIBUTION.md: {e}"))?;
    let mut missing = Vec::new();
    for f in files.lines() {
        let ext = Path::new(f).extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if !ASSET_EXT.contains(&ext.as_str()) {
            continue;
        }
        // Generated icon trees are covered by their directory row.
        let covered = attribution.contains(&format!("`{f}`"))
            || Path::new(f).ancestors().skip(1).any(|a| !a.as_os_str().is_empty() && attribution.contains(&format!("`{}/`", a.display())));
        if !covered {
            missing.push(f.to_string());
        }
    }
    if missing.is_empty() {
        println!("assets: ok");
        Ok(())
    } else {
        Err(format!("assets without an ATTRIBUTION.md row:\n  {}", missing.join("\n  ")))
    }
}

/// `transit-rt` type-checks and lints clean on every platform it has code for (ADR 0013, 5),
/// with and without the portable fallback. Needs `rustup target add` for each; no linker needed.
const RT_TARGETS: &[&str] = &["x86_64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin"];

fn rt_targets() -> Result<(), String> {
    for t in RT_TARGETS {
        for features in [None, Some("force-fallback")] {
            let mut args = vec!["clippy", "--target", t, "-p", "transit-rt", "--all-targets"];
            if let Some(f) = features {
                args.extend(["--features", f]);
            }
            args.extend(["--", "-D", "warnings"]);
            cargo(&args)?;
        }
    }
    Ok(())
}

/// `cargo xtask audio-bench <options>`: the backend benchmark harness (ADR 0016), `tools/audio-bench`.
/// It lives in its own crate because it depends on playback (xtask has no workspace dependencies).
/// Release build: the figures are timings. See `docs/benchmarks/README.md`.
fn audio_bench(args: &[String]) -> Result<(), String> {
    let mut command = vec!["run".to_string(), "-q".into(), "--release".into(), "-p".into(), "audio-bench".into(), "--".into()];
    command.extend(args.iter().cloned());
    cargo(&command.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The device-free mode, for CI: opens no audio device.
fn audio_bench_fake() -> Result<(), String> {
    cargo(&["run", "-q", "-p", "audio-bench", "--", "--backend", "fake", "--seconds", "2", "--loopback"])
}

/// The test step of `ci`, over `selection`.
fn test_step(selection: &[&str]) -> Result<(), String> {
    cargo(&[&["test"], selection].concat())
}

/// Not a gate, and not in the usage: `xtask/tests/cargo_xtask.rs` has the running program start the test step of `ci`
/// with it, as far as that step can replace the program.
const BUILD_OWN_TESTS: &str = "build-own-tests";

fn ci() -> Result<(), String> {
    let steps: Vec<(&str, Box<dyn Fn() -> Result<(), String>>)> = vec![
        ("fmt", Box::new(|| cargo(&["fmt", "--all", "--", "--check"]))),
        ("clippy", Box::new(|| cargo(&["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]))),
        // Before the test run: a feature that only the test build of this program has makes that run fail on Windows
        // with no more than "Access is denied". This gate names the crate and the feature.
        ("feature-leaks", Box::new(feature_leaks)),
        ("test", Box::new(|| test_step(&["--workspace"]))),
        ("assets", Box::new(assets)),
        ("layers", Box::new(layers)),
        ("timing", Box::new(|| timing::run(&root()))),
        ("help", Box::new(|| help::run(&root(), &[]))),
        ("indexes", Box::new(|| indexes::run(&root(), &["--check".to_string()]))),
        ("ci-filters", Box::new(|| ci_path_filters::run(&root()))),
        ("rt-targets", Box::new(rt_targets)),
        ("audio-bench-fake", Box::new(audio_bench_fake)),
    ];
    let mut summary = Vec::new();
    for (name, f) in &steps {
        match f() {
            Ok(()) => summary.push(format!("ok    {name}")),
            Err(e) => {
                summary.push(format!("FAIL  {name}"));
                println!("{}", summary.join("\n"));
                return Err(e);
            }
        }
    }
    println!("{}", summary.join("\n"));
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(platform) = std::env::var(feature_leaks::HOST) {
        return match feature_leaks::answer_as_rustc(&platform, &args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(gate) = args.first().map(String::as_str).filter(|g| {
        [
            "ci",
            "layers",
            "file-size",
            "temp-dirs",
            "assets",
            "timing",
            "rt-targets",
            "audio-bench",
            "ico",
            "help",
            "indexes",
            "feature-leaks",
            "ci-filters",
            "follow-read",
        ]
        .contains(g)
    }) {
        announce(gate);
    }
    let r = match args.first().map(String::as_str) {
        Some("ci") => ci(),
        Some(BUILD_OWN_TESTS) => test_step(&["--package", "xtask", "--no-run"]),
        Some("layers") => layers(),
        Some("file-size") => file_size::run(&root()),
        Some("temp-dirs") => temp_dirs::run(&root()),
        Some("help") => help::run(&root(), args.get(1..).unwrap_or(&[])),
        Some("indexes") => indexes::run(&root(), args.get(1..).unwrap_or(&[])),
        Some("ci-filters") => ci_path_filters::run(&root()),
        Some("follow-read") => follow_read::run(args.get(1..).unwrap_or(&[]), &cargo_command),
        Some("assets") => assets(),
        Some("timing") => timing::run(&root()),
        Some("rt-targets") => rt_targets(),
        Some("audio-bench") => audio_bench(args.get(1..).unwrap_or(&[])),
        Some("feature-leaks") => feature_leaks(),
        Some("ico") => ico::run(args.get(1..).unwrap_or(&[])),
        _ => Err("usage: cargo xtask <ci|layers|file-size|temp-dirs|assets|timing|rt-targets|audio-bench|ico|help|indexes|feature-leaks|ci-filters|follow-read>"
            .into()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod cargo_environment_tests;
#[cfg(test)]
mod tests;
