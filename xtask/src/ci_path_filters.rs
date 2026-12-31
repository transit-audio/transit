//! `cargo xtask ci-filters`: holds the path filters of `.github/workflows/` to the rule in
//! `docs/contributing/evidence/ci-path-filters.md`. `ci.yml` may skip a file only when no build and no test reads it
//! and another workflow runs every check that does. The checks read the workflow files, the manifests, the sources and
//! the documents of the checkout, so an edit to any of them that breaks the rule fails here. The tests of this module
//! run the same checks in `ci.yml`, and break what each one guards.
//!
//! What they cannot see:
//!
//! - a file that code reads under a path put together at run time from pieces these checks do not join, for example a
//!   folder kept in a variable or a file name read from data (a new reader of that kind needs its row added by hand);
//! - a path in a string that also holds a space, a file type that is not scanned, and vendored code;
//! - whether GitHub matches a renamed file under its old name.

mod glob;
mod named_paths;
mod pinned;
#[cfg(test)]
mod tests;
mod workflow;

use crate::doc_links::{self, Link, NOT_VENDORED};
use named_paths::Named;
use pinned::{EVENTS, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use workflow::Triggers;

/// The problems a check finds, or why it could not look.
type Found = Result<Vec<String>, String>;

/// Every check, by name. The command runs them all; the tests run each on the checkout and break what each guards.
const CHECKS: &[(&str, fn(&Checkout) -> Found)] = &[
    ("lists", list_problems),
    ("events", event_problems),
    ("guard", guard_problems),
    ("own inputs", own_input_problems),
    ("realtime", realtime_problems),
    ("readers", reader_problems),
    ("stale rows", stale_row_problems),
    ("help pages", help_page_problems),
    ("index", index_problems),
    ("website", website_problems),
    ("assets", asset_problems),
    ("new pictures", new_picture_problems),
    ("release notes", release_note_problems),
];

/// `cargo xtask ci-filters`.
pub fn run(root: &Path) -> Result<(), String> {
    judge(&Checkout::read(root)?)?;
    println!("ci-filters: ok ({} checks)", CHECKS.len());
    Ok(())
}

fn judge(c: &Checkout) -> Result<(), String> {
    let mut problems = Vec::new();
    for (name, find) in CHECKS {
        problems.extend(find(c).unwrap_or_else(|e| vec![format!("could not look: {e}")]).into_iter().map(|problem| format!("{name}: {problem}")));
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(format!("ci-filters: {} problem(s), see docs/contributing/evidence/ci-path-filters.md:\n{}", problems.len(), problems.join("\n")))
}

/// Who may name a skipped path: the file, exactly that path and why it is no reader `ci.yml` misses. A path below a
/// listed folder needs its own row, so a new read in a listed file is found.
const ALLOWED: &[(&str, &str, &str)] = &[
    (".github/workflows/indexes.yml", "docs/known-issues/README.md", "the index workflow itself: it runs on this path"),
    (".github/workflows/indexes.yml", "docs/adr/README.md", "the index workflow itself: it runs on this path"),
    (".github/workflows/indexes.yml", "docs/escapes/README.md", "the index workflow itself: it runs on this path"),
    (".github/workflows/indexes.yml", "docs/contributing/evidence/gates.md", "named in an error message"),
    (".github/workflows/release.yml", "docs/releases", "the release body, which release.yml reads at a tag; ci.yml has no such step"),
    ("apps/transit/src/cli.rs", "docs", "the folder of building.md and releasing.md, which its test joins by name"),
    ("xtask/src/help.rs", "docs", "the folder of the pages that help entries name, which have their own test here"),
    ("xtask/src/indexes.rs", "docs/known-issues", "the index tool, which indexes.yml runs"),
    ("xtask/src/indexes.rs", "docs/known-issues/README.md", "the index tool, which indexes.yml runs"),
    ("xtask/src/indexes.rs", "docs/known-issues/entries", "the index tool, which indexes.yml runs"),
    ("xtask/src/indexes.rs", "docs/adr", "the index tool, which indexes.yml runs"),
    ("xtask/src/indexes.rs", "docs/escapes", "the index tool, which indexes.yml runs"),
];

/// Tests of the index tool and of these filters, whose paths are examples and lists: they may name any path,
/// but not include a skipped file, which the build of the tests in `ci.yml` would read.
const EXAMPLES: &[&str] = &[
    "xtask/src/indexes_tests.rs",
    "xtask/src/ci_path_filters.rs",
    "xtask/src/ci_path_filters/glob.rs",
    "xtask/src/ci_path_filters/named_paths.rs",
    "xtask/src/ci_path_filters/pinned.rs",
    "xtask/src/ci_path_filters/tests.rs",
];

fn may_name(file: &str, named: &Named) -> bool {
    (EXAMPLES.contains(&file) && !named.include) || ALLOWED.iter().any(|(f, p, _)| *f == file && *p == named.path)
}

/// The files read as scripts, by extension. The Markdown is prose, and `docs/` and `site/` hold no program that
/// `ci.yml` runs (what the website reads has its own test here).
const SCRIPTS: &[&str] = &["sh", "ps1", "py", "js", "yml", "yaml", "toml", "wxs", "in"];

/// What the Realtime jobs read besides their crates: cargo's and clippy's settings, the checkout rules, the workflow.
const REALTIME_SETTINGS: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    ".cargo/config.toml",
    "clippy.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".gitattributes",
    ".github/workflows/rt.yml",
];

/// The checkout: every file git lists and the triggers of the four workflows.
#[derive(Clone)]
struct Checkout {
    root: PathBuf,
    files: Vec<String>,
    ci: Triggers,
    rt: Triggers,
    indexes: Triggers,
    /// The text of `indexes.yml`, for the steps of its jobs.
    index_workflow: String,
    pages: Triggers,
}

impl Checkout {
    fn read(root: &Path) -> Result<Checkout, String> {
        let triggers = |name: &str| workflow::triggers(&read(root, &format!(".github/workflows/{name}"))?).map_err(|e| format!("{name}: {e}"));
        Ok(Checkout {
            files: doc_links::repository_files(root, &[])?,
            ci: triggers("ci.yml")?,
            rt: triggers("rt.yml")?,
            indexes: triggers("indexes.yml")?,
            index_workflow: read(root, ".github/workflows/indexes.yml")?,
            pages: triggers("pages.yml")?,
            root: root.to_path_buf(),
        })
    }

    /// Whether either list of `ci.yml` ignores `path`.
    fn ci_skips(&self, path: &str) -> bool {
        ["push", "pull_request"].iter().any(|event| any(self.ci.list(event, "paths-ignore"), path))
    }

    fn skipped(&self) -> Result<Vec<&str>, String> {
        let skipped: Vec<&str> = self.files.iter().map(String::as_str).filter(|f| self.ci_skips(f)).collect();
        if skipped.is_empty() { Err("ci.yml skips nothing: this would check nothing".into()) } else { Ok(skipped) }
    }

    /// The files at `path`: itself, or everything under it when it is a folder.
    fn at<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a str> {
        self.files.iter().map(String::as_str).filter(move |f| is_at_or_under(f, path))
    }
}

fn read(root: &Path, file: &str) -> Result<String, String> {
    std::fs::read_to_string(root.join(file)).map(|text| crate::indexes::normalize(&text)).map_err(|e| format!("{file}: {e}"))
}

/// Whether a pattern of `list` matches `path`. The workflow reader has refused every pattern `glob` does not know.
fn any(list: Option<&[String]>, path: &str) -> bool {
    list.unwrap_or_default().iter().any(|pattern| glob::matches(pattern, path) == Ok(true))
}

// ---- 1. the lists of one workflow agree ----

fn list_problems(c: &Checkout) -> Found {
    let mut problems = Vec::new();
    for (name, triggers, key) in [("ci.yml", &c.ci, "paths-ignore"), ("rt.yml", &c.rt, "paths")] {
        match (triggers.list("push", key), triggers.list("pull_request", key)) {
            (Some(push), Some(pull)) if push == pull => {}
            (Some(push), Some(pull)) => {
                let differ: Vec<_> = push.iter().filter(|p| !pull.contains(p)).chain(pull.iter().filter(|p| !push.contains(p))).collect();
                problems.push(format!("{name}: the push and pull_request `{key}` lists differ: {differ:?}"));
            }
            _ => problems.push(format!("{name}: push and pull_request both need a `{key}` list")),
        }
    }
    Ok(problems)
}

// ---- what starts each workflow, and the index workflow runs these checks whatever the filters say ----

/// Ends every message about something `pinned.rs` holds.
const POLICY: &str = "this is a change of qualification policy: if it is meant, make it in xtask/src/ci_path_filters/pinned.rs too and \
    justify it in docs/contributing/evidence/ci-path-filters.md";

fn event_problems(c: &Checkout) -> Found {
    let mut problems = Vec::new();
    for (name, events) in EVENTS {
        let found = match *name {
            "ci.yml" => &c.ci,
            "indexes.yml" => &c.indexes,
            "rt.yml" => &c.rt,
            _ => &c.pages,
        };
        let mut wanted: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (event, keys) in *events {
            let values = wanted.entry(event.to_string()).or_default();
            for (key, value) in *keys {
                let (text, list) = match value {
                    Value::Text(text) => (*text, None),
                    Value::Paths(list) => ("", Some(*list)),
                };
                values.insert(key.to_string(), text.to_string());
                let there = found.list(event, key);
                if let (Some(list), Some(there)) = (list, there)
                    && list != there
                {
                    let added: Vec<_> = there.iter().filter(|p| !list.contains(&p.as_str())).collect();
                    let gone: Vec<_> = list.iter().filter(|p| !there.iter().any(|t| t == *p)).collect();
                    problems.push(format!("{name}: the `{key}` list of {event} is not the pinned one (added {added:?}, gone {gone:?}): {POLICY}"));
                }
            }
        }
        if found.events != wanted {
            problems.push(format!("{name} starts on {:?}, not {wanted:?}: {POLICY}", found.events));
        }
    }
    Ok(problems)
}

/// What decides how `ci.yml` builds and judges, so `ci.yml` may never skip it, whatever another workflow runs on. No
/// source names most of these: cargo and its tools read them. The issue forms are the one part of `.github/` that
/// nothing here reads.
const NEVER_SKIPPED: &[&str] = &[
    "**/.cargo/**",
    "**/Cargo.toml",
    "Cargo.lock",
    "rust-toolchain*",
    "**/clippy.toml",
    "deny.toml",
    "rustfmt.toml",
    ".gitattributes",
    ".github/**",
    "xtask/**",
];
const ISSUE_FORMS: &str = ".github/ISSUE_TEMPLATE";

fn is_own_input(path: &str) -> bool {
    !is_at_or_under(path, ISSUE_FORMS) && NEVER_SKIPPED.iter().any(|pattern| glob::matches(pattern, path) == Ok(true))
}

/// Holds without the pinned lists: a second line of defense when those are changed too.
fn own_input_problems(c: &Checkout) -> Found {
    // Not in the repository today, and read by cargo or rustup as soon as they are.
    let new = [".cargo/config", "rust-toolchain", "rust-toolchain.toml"].into_iter().filter(|f| c.ci_skips(f));
    let own = c.skipped()?.into_iter().filter(|f| is_own_input(f)).chain(new);
    Ok(own
        .map(|f| format!("ci.yml skips {f}, which it may never skip: it decides how CI builds or judges. Take the pattern out of ci.yml"))
        .collect())
}

/// The step of `indexes.yml` that runs these checks.
const GUARD_STEP: &str = "- run: cargo --locked xtask ci-filters";

/// The jobs of `indexes.yml`: the condition and the keys of each. The two conditions cover every event.
const INDEX_JOBS: &[(&str, &str, &[&str])] = &[
    ("validate", "github.event_name == 'pull_request'", &["if", "name", "runs-on", "steps", "timeout-minutes"]),
    ("regenerate", "github.event_name != 'pull_request'", &["if", "name", "permissions", "runs-on", "steps", "timeout-minutes"]),
];
const INDEX_KEYS: &[&str] = &["concurrency", "env", "jobs", "name", "on", "permissions"];
const INDEX_ENVIRONMENT: &[&str] = &["CARGO_TERM_COLOR", "RUST_TOOLCHAIN"];

/// What `cargo xtask` stands for in `.cargo/config.toml`.
const XTASK: &str = "run --package xtask --";

/// The index workflow is where a change that `ci.yml` skips meets these checks, so nothing may keep them from running
/// there or hide their failure: each job has the step, plain, and no key that is not known here (a `strategy`,
/// `defaults` or `continue-on-error` could turn it off), and a push that changes any workflow starts it. `EVENTS`
/// holds its triggers. `ci.yml` runs them too.
fn guard_problems(c: &Checkout) -> Found {
    let mut problems = Vec::new();
    let known = "a new one is added in xtask/src/ci_path_filters.rs too, on purpose";
    let top: Vec<&str> = c.indexes.top.iter().map(String::as_str).collect();
    if top != INDEX_KEYS {
        problems.push(format!("indexes.yml has the top-level keys {top:?}, not {INDEX_KEYS:?}: {known}"));
    }
    match workflow::environment(&c.index_workflow) {
        Ok(names) if names.iter().eq(INDEX_ENVIRONMENT) => {}
        Ok(names) => problems.push(format!("indexes.yml sets the variables {names:?}, not {INDEX_ENVIRONMENT:?}: {known}")),
        Err(e) => problems.push(format!("indexes.yml: {e}")),
    }
    let jobs = workflow::jobs(&c.index_workflow).unwrap_or_else(|e| {
        problems.push(format!("indexes.yml: {e}"));
        Vec::new()
    });
    if !jobs.iter().map(|job| job.name).eq(INDEX_JOBS.iter().map(|(name, ..)| *name)) {
        problems.push(format!("indexes.yml has the jobs {:?}: {known}", jobs.iter().map(|job| job.name).collect::<Vec<_>>()));
    }
    for (job, (name, condition, keys)) in jobs.iter().zip(INDEX_JOBS) {
        if job.keys.get("if") != Some(condition) {
            problems.push(format!("indexes.yml: the job {name} needs `if: {condition}`, and has {:?}", job.keys.get("if")));
        }
        if !job.keys.keys().eq(keys.iter()) {
            problems.push(format!("indexes.yml: the job {name} has the keys {:?}, not {keys:?}: {known}", job.keys.keys().collect::<Vec<_>>()));
        }
        // A line indented further than the dash belongs to the step: an `if:`, or more of the command.
        let plain = |n: usize| job.steps[n] == (6, GUARD_STEP) && job.steps.get(n + 1).is_none_or(|(indent, _)| *indent <= 6);
        if !(0..job.steps.len()).any(plain) {
            problems.push(format!("indexes.yml: the job {name} lacks the step `{GUARD_STEP}`, with nothing added to it"));
        }
        // Without inputs, the checkout of a pull request is the pull request; `ref: main` belongs to the other job.
        let checkout = job.steps.iter().position(|(_, line)| line.starts_with("- uses: actions/checkout@"));
        let bare = checkout.is_some_and(|n| job.steps.get(n + 1).is_none_or(|(indent, _)| *indent <= 6));
        if *name == "validate" && !bare {
            problems.push("indexes.yml: the checkout of the job validate takes no `with:`: it judges the pull request itself".to_string());
        }
    }
    let config: toml::Table = read(&c.root, ".cargo/config.toml")?.parse().map_err(|e| format!(".cargo/config.toml: {e}"))?;
    let alias = config.get("alias").and_then(|alias| alias.get("xtask")).and_then(toml::Value::as_str);
    if alias != Some(XTASK) {
        problems.push(format!(".cargo/config.toml: `cargo xtask` is {alias:?}, not {XTASK:?}, so its gates may not run"));
    }
    let workflows = c.at(".github/workflows").filter(|f| !any(c.indexes.list("push", "paths"), f));
    problems.extend(workflows.map(|f| format!("indexes.yml does not run on a push that changes {f}, so a filter could skip its own check")));
    Ok(problems)
}

// ---- 2. the Realtime workflow runs on what it builds ----

/// The folders of `transit-rt`, `transit-mix`, `transit-playback` and `xtask` and of every path dependency they
/// build. A dependency's own development dependencies are not built with it.
fn realtime_folders(c: &Checkout) -> Result<BTreeSet<String>, String> {
    #[derive(serde::Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }
    #[derive(serde::Deserialize)]
    struct Package {
        name: String,
        manifest_path: String,
        dependencies: Vec<Dependency>,
    }
    #[derive(serde::Deserialize)]
    struct Dependency {
        kind: Option<String>,
        path: Option<String>,
    }
    let args = ["metadata", "--no-deps", "--offline", "--locked", "--format-version", "1"];
    let out = crate::for_reading(&mut crate::cargo_command()).args(args).output().map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata: {}", String::from_utf8_lossy(&out.stderr)));
    }
    let metadata: Metadata = serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let root = format!("{}/", c.root.to_string_lossy().replace('\\', "/"));
    let relative = |path: &str| {
        let path = path.replace('\\', "/");
        path.strip_prefix(&root).map(str::to_string).ok_or_else(|| format!("{path} is outside {root}"))
    };
    let mut packages = BTreeMap::new();
    for package in &metadata.packages {
        packages.insert(relative(&package.manifest_path)?.trim_end_matches("/Cargo.toml").to_string(), package);
    }
    let roots = ["transit-rt", "transit-mix", "transit-playback", "xtask"];
    let mut todo: Vec<String> = packages.iter().filter(|(_, p)| roots.contains(&p.name.as_str())).map(|(folder, _)| folder.clone()).collect();
    if todo.len() != roots.len() {
        return Err(format!("the crates {roots:?} are in {todo:?}"));
    }
    let own_tests: BTreeSet<String> = todo.iter().cloned().collect();
    let mut found = BTreeSet::new();
    while let Some(folder) = todo.pop() {
        if !found.insert(folder.clone()) {
            continue;
        }
        let package = packages.get(&folder).ok_or_else(|| format!("the path dependency {folder} is not a workspace member"))?;
        for dependency in &package.dependencies {
            if let Some(path) = &dependency.path
                && (dependency.kind.as_deref() != Some("dev") || own_tests.contains(&folder))
            {
                todo.push(relative(path)?);
            }
        }
    }
    // The closure of transit-mix is deep; a short one means the metadata was read wrongly.
    if found.contains("crates/time") && found.len() > 10 { Ok(found) } else { Err(format!("the Realtime jobs build only {found:?}")) }
}

fn realtime_problems(c: &Checkout) -> Found {
    let folders = realtime_folders(c)?;
    let mut problems = Vec::new();
    for event in ["push", "pull_request"] {
        let list = c.rt.list(event, "paths");
        // One file per folder is enough to name it.
        problems.extend(folders.iter().filter_map(|folder| {
            let missed = c.at(folder).find(|f| !any(list, f))?;
            Some(format!("rt.yml ({event}) does not run on {missed}, of a crate its jobs build: add '{folder}/**' to its lists and the pinned one"))
        }));
        let manifests = c.files.iter().map(String::as_str).filter(|f| f.ends_with("/Cargo.toml"));
        let settings = REALTIME_SETTINGS.iter().copied().chain(manifests);
        problems.extend(settings.filter(|f| !any(list, f)).map(|f| format!("rt.yml ({event}) does not run on {f}, which its jobs read")));
    }
    Ok(problems)
}

// ---- 3. nothing reads a skipped file ----

/// Every path the sources, scripts and workflows name, by file.
fn named_paths(c: &Checkout, skipped: &[&str]) -> Result<Vec<(String, Named)>, String> {
    let tops: BTreeSet<&str> = skipped.iter().filter_map(|f| f.split('/').next()).collect();
    let mut out = Vec::new();
    for file in doc_links::repository_files(&c.root, &[NOT_VENDORED])? {
        let extension = file.rsplit_once('.').map_or("", |(_, e)| e);
        let named = if extension == "rs" {
            named_paths::in_rust(&file, &read(&c.root, &file)?, &tops)?
        } else if SCRIPTS.contains(&extension) && !file.starts_with("docs/") && !file.starts_with("site/") {
            let text = read(&c.root, &file)?;
            let filters = if file.starts_with(".github/workflows/") {
                workflow::triggers(&text).map_err(|e| format!("{file}: {e}"))?.lines
            } else {
                BTreeSet::new()
            };
            named_paths::in_script(&text, &tops, &filters)
        } else {
            continue;
        };
        out.extend(named.into_iter().map(|n| (file.clone(), n)));
    }
    Ok(out)
}

fn is_at_or_under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The named paths that are a skipped file or a folder that holds one.
fn readers<'a>(named: &'a [(String, Named)], skipped: &[&str]) -> Vec<&'a (String, Named)> {
    named.iter().filter(|(_, n)| skipped.iter().any(|f| is_at_or_under(f, &n.path))).collect()
}

fn reader_problems(c: &Checkout) -> Found {
    let skipped = c.skipped()?;
    let named = named_paths(c, &skipped)?;
    let problems = readers(&named, &skipped).into_iter().filter(|(file, n)| !may_name(file, n));
    Ok(problems.map(|(file, n)| format!("{file}:{} names {}, which ci.yml skips (a reader the skip list misses?)", n.line, n.path)).collect())
}

/// A row of `ALLOWED` or `EXAMPLES` that nothing needs any more would hide the next reader.
fn stale_row_problems(c: &Checkout) -> Found {
    let skipped = c.skipped()?;
    let named = named_paths(c, &skipped)?;
    let found = readers(&named, &skipped);
    let rows = ALLOWED.iter().filter(|(f, p, _)| !found.iter().any(|(file, n)| file == f && n.path == *p));
    let stale = rows.map(|(f, p, _)| format!("ALLOWED lists {p} in {f}, which no longer names it: remove the row"));
    let files = EXAMPLES.iter().filter(|f| !found.iter().any(|(file, _)| file == *f));
    Ok(stale.chain(files.map(|f| format!("EXAMPLES lists {f}, which names no skipped path: remove it"))).collect())
}

/// `page = "x.md"` in a help catalog names `docs/x.md`, which `cargo xtask help` reads.
fn help_page_problems(c: &Checkout) -> Found {
    let skipped = c.skipped()?;
    let mut pages = Vec::new();
    for file in c.at("docs/help").filter(|f| f.ends_with(".toml")) {
        let table: toml::Table = read(&c.root, file)?.parse().map_err(|e| format!("{file}: {e}"))?;
        pages.extend(table.get("page").and_then(toml::Value::as_str).map(|page| (file, format!("docs/{page}"))));
    }
    if pages.is_empty() {
        return Err("no help catalog names a page: has the key moved?".into());
    }
    let problems =
        pages.iter().filter(|(_, page)| skipped.contains(&page.as_str())).map(|(file, page)| format!("{file} fills {page}, which ci.yml skips"));
    Ok(problems.collect())
}

// ---- 4. the index workflow runs on what ci.yml skips ----

fn index_problems(c: &Checkout) -> Found {
    let list = c.indexes.list("push", "paths");
    let skipped: BTreeSet<&str> = c.skipped()?.into_iter().collect();
    let mut problems: Vec<String> = skipped
        .iter()
        .filter(|f| !any(list, f))
        .map(|f| {
            // Never "add it to indexes.yml": that would make a wrong skip look right.
            format!(
                "ci.yml skips {f} and no workflow checks a push that changes it: take the pattern out of ci.yml, unless \
                 docs/contributing/evidence/ci-path-filters.md has a row that shows nothing builds or tests it"
            )
        })
        .collect();
    // The check resolves these, so deleting one must run the check in one of the two workflows.
    let links = doc_links::checked_links(&c.root)?.into_iter().filter_map(|l| Some((format!("{}:{}", l.file, l.link.line), l.resolved?)));
    let coming = doc_links::coming_adrs(&c.root)?.into_iter().map(|l| (format!("{}:{}", doc_links::COMING, l.line), l.target));
    let targets: Vec<(String, String)> = links.chain(coming).collect();
    if targets.len() < 100 {
        return Err(format!("the index check follows only {} links", targets.len()));
    }
    for (at, target) in &targets {
        let missed = c.at(target).find(|f| skipped.contains(f) && !any(list, f));
        problems.extend(missed.map(|f| format!("{at} links to {f}, whose deletion runs neither ci.yml nor indexes.yml")));
    }
    Ok(problems)
}

// ---- 5. the website workflow runs on what the site reads ----

/// The Markdown pages the website publishes from outside `site/`, from the content mounts of `site/hugo.toml`.
fn website_pages(c: &Checkout) -> Result<Vec<String>, String> {
    let config: toml::Table = read(&c.root, "site/hugo.toml")?.parse().map_err(|e| format!("site/hugo.toml: {e}"))?;
    let mounts =
        config.get("module").and_then(|module| module.get("mounts")).and_then(toml::Value::as_array).ok_or("site/hugo.toml has no mounts")?;
    let mut pages = Vec::new();
    for mount in mounts {
        let text = |key: &str| mount.get(key).and_then(toml::Value::as_str).unwrap_or_default();
        let Some(source) = text("source").strip_prefix("../").filter(|_| text("target").starts_with("content/")) else { continue };
        let patterns: Vec<&str> = mount.get("files").and_then(toml::Value::as_array).into_iter().flatten().filter_map(toml::Value::as_str).collect();
        for file in c.at(source) {
            let name = file.strip_prefix(source).unwrap_or(file).trim_start_matches('/');
            let mut published = patterns.is_empty();
            for pattern in &patterns {
                published |= glob::matches(pattern, name)?;
            }
            if published {
                pages.push(file.to_string());
            }
        }
    }
    let known = pages.iter().any(|p| p == "docs/user-guide.md") && pages.iter().any(|p| p.starts_with("docs/releases/v"));
    if known { Ok(pages) } else { Err(format!("site/hugo.toml publishes only {pages:?}")) }
}

/// The Features section of the README, cut as `site/layouts/features/single.html` cuts it.
fn features(readme: &str) -> Result<&str, String> {
    let (_, rest) = readme.split_once("\n## Features\n").ok_or("README.md has no Features section")?;
    Ok(rest.split("\n## ").next().unwrap_or(rest))
}

fn website_problems(c: &Checkout) -> Found {
    let pages = website_pages(c)?;
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut add = |file: &str, folder: &str, links: Vec<Link>| -> Result<(), String> {
        for link in links {
            // The website reads a target that starts with `/` from the repository root.
            let (folder, target) = match link.target.strip_prefix('/') {
                Some(rest) => ("", rest.split(['#', '?']).next()),
                None => (folder, link.path()),
            };
            let Some(target) = target else { continue };
            let path = doc_links::resolve(folder, target).ok_or_else(|| format!("{file}: {target} leaves the repository"))?;
            targets.push((file.to_string(), path));
        }
        Ok(())
    };
    for page in &pages {
        add(page, page.rsplit_once('/').map_or("", |(folder, _)| folder), doc_links::links(&read(&c.root, page)?))?;
    }
    add("README.md (Features)", "", doc_links::links(features(&read(&c.root, "README.md")?)?))?;
    let coming = doc_links::coming_adrs(&c.root)?;
    if coming.is_empty() {
        return Err(format!("{} names no ADR: has the key moved?", doc_links::COMING));
    }
    add(doc_links::COMING, "", coming)?;
    let sources = pages.into_iter().chain(["README.md", "docs/news.toml"].map(String::from)).chain(c.at("site").map(str::to_string));
    targets.extend(sources.map(|page| ("the site itself".to_string(), page)));

    let list = c.pages.list("push", "paths");
    let missed = targets.iter().filter_map(|(file, target)| Some((file, c.at(target).find(|f| !any(list, f))?)));
    Ok(missed.map(|(file, f)| format!("{file} links to or is built from {f}, and pages.yml does not run on a push that changes it")).collect())
}

// ---- 6. the asset gate ----

/// `cargo xtask assets` lists every tracked file, so a picture or sound must run `ci.yml` wherever it is.
fn asset_problems(c: &Checkout) -> Found {
    let asset = |f: &&str| f.rsplit_once('.').is_some_and(|(_, e)| crate::ASSET_EXT.contains(&e.to_ascii_lowercase().as_str()));
    Ok(c.skipped()?.into_iter().filter(asset).map(|f| format!("ci.yml skips {f}, which `cargo xtask assets` wants a row for")).collect())
}

/// A picture that does not exist yet must run `ci.yml` too, in any folder that holds a skipped file.
fn new_picture_problems(c: &Checkout) -> Found {
    let folders: BTreeSet<&str> = c.skipped()?.iter().filter_map(|f| f.rsplit_once('/').map(|(folder, _)| folder)).collect();
    let pictures = folders.iter().flat_map(|folder| crate::ASSET_EXT.iter().map(move |extension| format!("{folder}/new.{extension}")));
    Ok(pictures.filter(|picture| c.ci_skips(picture)).map(|picture| format!("ci.yml would skip {picture}")).collect())
}

/// Only the release notes themselves are skipped under `docs/releases/`, not a picture or data beside them.
fn release_note_problems(c: &Checkout) -> Found {
    let mut problems = Vec::new();
    if !c.ci_skips("docs/releases/v9.9.9.md") {
        problems.push("ci.yml does not skip a release note".to_string());
    }
    let others = ["docs/releases/v9.9.9.png", "docs/releases/images/mixer.webp", "docs/releases/demo.wav", "docs/releases/data.json"];
    problems.extend(others.iter().filter(|f| c.ci_skips(f)).map(|f| format!("ci.yml would skip {f}")));
    Ok(problems)
}
