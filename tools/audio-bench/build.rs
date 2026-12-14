//! Embeds the commit the tool was built from (`TRANSIT_BUILD`), the way `apps/transit/build.rs`
//! does for the app: `<short sha> <commit date>`, the `TRANSIT_BUILD` environment variable when
//! set (a build from a source archive), `unknown` when neither is available. No dependency.

fn build_id() -> String {
    println!("cargo:rerun-if-env-changed=TRANSIT_BUILD");
    if let Ok(id) = std::env::var("TRANSIT_BUILD") {
        return id;
    }
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()).filter(|s| !s.is_empty())
    };
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    match (git(&["rev-parse", "--short=8", "HEAD"]), git(&["log", "-1", "--format=%cs"])) {
        (Some(sha), Some(date)) => format!("{sha} {date}"),
        (Some(sha), None) => sha,
        _ => "unknown".into(),
    }
}

fn main() {
    println!("cargo:rustc-env=TRANSIT_BUILD={}", build_id());
    println!("cargo:rerun-if-changed=build.rs");
}
