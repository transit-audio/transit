//! `ci_path_filters_cover_every_reader`: the tests that hold the path filters of `.github/workflows/` to the rule in
//! `docs/contributing/evidence/ci-path-filters.md`. `ci.yml` may skip a file only when no build and no test reads it
//! and another workflow runs every check that does. They read the workflow files, the manifests, the sources and the
//! documents of the checkout, so an edit to any of them that breaks the rule fails here. `indexes.yml` runs them too,
//! on every pull request and on every push that changes a workflow or a file `ci.yml` skips.
//!
//! What they cannot see:
//!
//! - a file that code reads under a path put together at run time from pieces these tests do not join, for example a
//!   folder kept in a variable or a file name read from data (a new reader of that kind needs its row added by hand);
//! - a path in a string that also holds a space, and a file type that is not scanned;
//! - whether GitHub matches a renamed file under its old name.

mod glob;
mod named_paths;
mod workflow;

use crate::doc_links::{self, Link, NOT_VENDORED};
use named_paths::Named;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use workflow::Triggers;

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
const EXAMPLES: &[&str] =
    &["xtask/src/indexes_tests.rs", "xtask/src/ci_path_filters.rs", "xtask/src/ci_path_filters/glob.rs", "xtask/src/ci_path_filters/named_paths.rs"];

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
    fn read() -> Checkout {
        let root = crate::root();
        let triggers = |name: &str| workflow::triggers(&read(&root, &format!(".github/workflows/{name}"))).unwrap_or_else(|e| panic!("{name}: {e}"));
        let files = doc_links::repository_files(&root, &[]).unwrap();
        let index_workflow = read(&root, ".github/workflows/indexes.yml");
        Checkout {
            files,
            ci: triggers("ci.yml"),
            rt: triggers("rt.yml"),
            indexes: triggers("indexes.yml"),
            index_workflow,
            pages: triggers("pages.yml"),
            root,
        }
    }

    /// The files `ci.yml` skips: those either of its lists ignores.
    fn skipped(&self) -> Vec<&str> {
        let skipped = self.files.iter().filter(|f| ["push", "pull_request"].iter().any(|event| any(self.ci.list(event, "paths-ignore"), f)));
        let skipped: Vec<&str> = skipped.map(String::as_str).collect();
        assert!(!skipped.is_empty(), "ci.yml skips nothing: these tests would check nothing");
        skipped
    }

    /// The files at `path`: itself, or everything under it when it is a folder.
    fn at<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a str> {
        self.files.iter().map(String::as_str).filter(move |f| f.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    }
}

fn read(root: &std::path::Path, file: &str) -> String {
    crate::indexes::normalize(&std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}")))
}

/// Whether a pattern of `list` matches `path`.
fn any(list: Option<&[String]>, path: &str) -> bool {
    list.unwrap_or_default().iter().any(|pattern| glob::matches(pattern, path).unwrap())
}

fn assert_none(problems: Vec<String>) {
    assert!(problems.is_empty(), "{} problem(s), see docs/contributing/evidence/ci-path-filters.md:\n{}", problems.len(), problems.join("\n"));
}

// ---- 1. the lists of one workflow agree ----

fn list_problems(c: &Checkout) -> Vec<String> {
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
    problems
}

#[test]
fn each_workflow_starts_on_exactly_the_known_events() {
    assert_none(event_problems(&Checkout::read()));
}

#[test]
fn the_push_and_pull_request_lists_are_identical() {
    assert_none(list_problems(&Checkout::read()));
}

// ---- the index workflow runs these tests, whatever the filters say ----

/// What starts a workflow: each event with its keys and their values (none for a path list, which has its own check).
type Events = &'static [(&'static str, &'static [(&'static str, &'static str)])];

/// Exactly what starts the four workflows. An event less, or a key more (`types`, `branches`, another list), can keep
/// a workflow from running, so a change is made here too, on purpose.
const EVENTS: &[(&str, Events)] = &[
    ("ci.yml", &[("push", &[("branches", "[main]"), ("paths-ignore", "")]), ("pull_request", &[("paths-ignore", "")]), ("workflow_dispatch", &[])]),
    ("indexes.yml", &[("push", &[("branches", "[main]"), ("paths", "")]), ("pull_request", &[]), ("workflow_dispatch", &[])]),
    (
        "rt.yml",
        &[("push", &[("branches", "[main]"), ("tags", "[\"v*\"]"), ("paths", "")]), ("pull_request", &[("paths", "")]), ("workflow_dispatch", &[])],
    ),
    // The website is built after the merge only.
    ("pages.yml", &[("push", &[("branches", "[main]"), ("paths", "")]), ("workflow_dispatch", &[])]),
];

fn event_problems(c: &Checkout) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, events) in EVENTS {
        let found = match *name {
            "ci.yml" => &c.ci,
            "indexes.yml" => &c.indexes,
            "rt.yml" => &c.rt,
            _ => &c.pages,
        };
        let wanted: BTreeMap<String, BTreeMap<String, String>> =
            events.iter().map(|(event, keys)| (event.to_string(), keys.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())).collect();
        if found.events != wanted {
            problems.push(format!("{name} starts on {:?}, not {wanted:?}: a change here is made in EVENTS too, on purpose", found.events));
        }
    }
    problems
}

/// The step of `indexes.yml` that runs this module.
const GUARD_STEP: &str = "- run: cargo test --locked -p xtask ci_path_filters";

/// The jobs of `indexes.yml`: the condition and the keys of each. The two conditions cover every event.
const INDEX_JOBS: &[(&str, &str, &[&str])] = &[
    ("validate", "github.event_name == 'pull_request'", &["if", "name", "runs-on", "steps", "timeout-minutes"]),
    ("regenerate", "github.event_name != 'pull_request'", &["if", "name", "permissions", "runs-on", "steps", "timeout-minutes"]),
];
const INDEX_KEYS: &[&str] = &["concurrency", "env", "jobs", "name", "on", "permissions"];
const INDEX_ENVIRONMENT: &[&str] = &["CARGO_TERM_COLOR", "RUST_TOOLCHAIN"];

/// The index workflow is where a change that `ci.yml` skips meets these tests, so nothing may keep them from running
/// there or hide their failure: each job has the step, plain, and no key that is not known here (a `strategy`,
/// `defaults` or `continue-on-error` could turn it off), and a push that changes any workflow starts it. `EVENTS`
/// holds its triggers. `ci.yml` runs them too and never skips a workflow or an xtask source, which are their inputs.
fn guard_problems(c: &Checkout) -> Vec<String> {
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
    }
    let workflows = c.at(".github/workflows").filter(|f| !any(c.indexes.list("push", "paths"), f));
    problems.extend(workflows.map(|f| format!("indexes.yml does not run on a push that changes {f}, so a filter could skip its own test")));
    let own = c.skipped().into_iter().filter(|f| f.starts_with(".github/workflows/") || f.starts_with("xtask/"));
    problems.extend(own.map(|f| format!("ci.yml skips {f}, which can change these tests or what they judge")));
    problems
}

#[test]
fn the_index_workflow_runs_these_tests_on_every_pull_request_and_workflow_change() {
    let module = module_path!().rsplit("::").next().unwrap();
    assert!(GUARD_STEP.ends_with(&format!(" {module}")), "the step selects the tests of this module, {module}");
    assert_none(guard_problems(&Checkout::read()));
}

// ---- 2. the Realtime workflow runs on what it builds ----

/// The folders of `transit-rt`, `transit-mix` and `xtask` and of every path dependency they build. A dependency's
/// own development dependencies are not built with it.
fn realtime_folders(c: &Checkout) -> BTreeSet<String> {
    let args = ["metadata", "--no-deps", "--offline", "--locked", "--format-version", "1"];
    let out = crate::cargo_command().args(args).output().unwrap();
    assert!(out.status.success(), "cargo metadata: {}", String::from_utf8_lossy(&out.stderr));
    let metadata: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let relative = |path: &str| {
        let path = path.replace('\\', "/");
        let root = c.root.to_string_lossy().replace('\\', "/");
        path.strip_prefix(&format!("{root}/")).unwrap_or_else(|| panic!("{path} is outside {root}")).to_string()
    };
    let packages: BTreeMap<String, &serde_json::Value> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (relative(p["manifest_path"].as_str().unwrap()).trim_end_matches("/Cargo.toml").to_string(), p))
        .collect();
    let roots = ["transit-rt", "transit-mix", "xtask"];
    let mut todo: Vec<String> = packages.iter().filter(|(_, p)| roots.iter().any(|r| p["name"] == *r)).map(|(folder, _)| folder.clone()).collect();
    assert_eq!(todo.len(), roots.len(), "{todo:?}");
    let own_tests: BTreeSet<String> = todo.iter().cloned().collect();
    let mut found = BTreeSet::new();
    while let Some(folder) = todo.pop() {
        if !found.insert(folder.clone()) {
            continue;
        }
        let package = packages.get(&folder).unwrap_or_else(|| panic!("the path dependency {folder} is not a workspace member"));
        for dependency in package["dependencies"].as_array().unwrap() {
            if let Some(path) = dependency["path"].as_str()
                && (dependency["kind"] != "dev" || own_tests.contains(&folder))
            {
                todo.push(relative(path));
            }
        }
    }
    found
}

fn realtime_problems(c: &Checkout, folders: &BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    for event in ["push", "pull_request"] {
        let list = c.rt.list(event, "paths");
        // One file per folder is enough to name it.
        problems.extend(folders.iter().filter_map(|folder| {
            let missed = c.at(folder).find(|f| !any(list, f))?;
            Some(format!("rt.yml ({event}) does not run on {missed}, of a crate its jobs build: add '{folder}/**'"))
        }));
        let manifests = c.files.iter().map(String::as_str).filter(|f| f.ends_with("/Cargo.toml"));
        let settings = REALTIME_SETTINGS.iter().copied().chain(manifests);
        problems.extend(settings.filter(|f| !any(list, f)).map(|f| format!("rt.yml ({event}) does not run on {f}, which its jobs read")));
    }
    problems
}

#[test]
fn the_realtime_workflow_runs_on_everything_its_jobs_build() {
    let c = Checkout::read();
    let folders = realtime_folders(&c);
    assert!(folders.contains("crates/time") && folders.len() > 10, "transit-mix has a deep closure: {folders:?}");
    assert_none(realtime_problems(&c, &folders));
}

// ---- 3. nothing reads a skipped file ----

/// Every path the sources, scripts and workflows name, by file.
fn named_paths(c: &Checkout, skipped: &[&str]) -> Vec<(String, Named)> {
    let tops: BTreeSet<&str> = skipped.iter().filter_map(|f| f.split('/').next()).collect();
    let mut out = Vec::new();
    for file in doc_links::repository_files(&c.root, &[NOT_VENDORED]).unwrap() {
        let extension = file.rsplit_once('.').map_or("", |(_, e)| e);
        let named = if extension == "rs" {
            named_paths::in_rust(&file, &read(&c.root, &file), &tops).unwrap()
        } else if SCRIPTS.contains(&extension) && !file.starts_with("docs/") && !file.starts_with("site/") {
            let text = read(&c.root, &file);
            let filters = if file.starts_with(".github/workflows/") {
                workflow::triggers(&text).unwrap_or_else(|e| panic!("{file}: {e}")).lines
            } else {
                BTreeSet::new()
            };
            named_paths::in_script(&text, &tops, &filters)
        } else {
            continue;
        };
        out.extend(named.into_iter().map(|n| (file.clone(), n)));
    }
    out
}

fn is_at_or_under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The named paths that are a skipped file or a folder that holds one.
fn readers<'a>(named: &'a [(String, Named)], skipped: &[&str]) -> Vec<&'a (String, Named)> {
    named.iter().filter(|(_, n)| skipped.iter().any(|f| is_at_or_under(f, &n.path))).collect()
}

fn reader_problems(c: &Checkout) -> Vec<String> {
    let skipped = c.skipped();
    let named = named_paths(c, &skipped);
    let problems = readers(&named, &skipped).into_iter().filter(|(file, n)| !may_name(file, n));
    problems.map(|(file, n)| format!("{file}:{} names {}, which ci.yml skips (a reader the skip list misses?)", n.line, n.path)).collect()
}

#[test]
fn no_source_script_or_workflow_names_a_skipped_file() {
    assert_none(reader_problems(&Checkout::read()));
}

#[test]
fn every_allowed_name_of_a_skipped_file_is_still_there() {
    let c = Checkout::read();
    let skipped = c.skipped();
    let named = named_paths(&c, &skipped);
    let found = readers(&named, &skipped);
    let rows = ALLOWED.iter().filter(|(f, p, _)| !found.iter().any(|(file, n)| file == f && n.path == *p));
    let stale = rows.map(|(f, p, _)| format!("ALLOWED lists {p} in {f}, which no longer names it: remove the row"));
    let files = EXAMPLES.iter().filter(|f| !found.iter().any(|(file, _)| file == *f));
    assert_none(stale.chain(files.map(|f| format!("EXAMPLES lists {f}, which names no skipped path: remove it"))).collect());
}

/// A row for a folder does not cover a file in it: the help tool may join `docs`, not read a record.
#[test]
fn an_allowed_folder_does_not_cover_what_is_in_it() {
    for file in ["apps/transit/src/cli.rs", "xtask/src/help.rs"] {
        let may = |path: &str| may_name(file, &Named { line: 1, path: path.to_string(), include: false });
        assert!(may("docs"));
        assert!(!may("docs/adr") && !may("docs/adr/0050-generated-indexes.md"), "{file}");
    }
}

/// The index tests run in `ci.yml` only, so an ADR they include would change them unseen.
#[test]
fn a_file_of_examples_may_name_a_skipped_file_but_not_include_it() {
    for file in EXAMPLES {
        let may = |include: bool| may_name(file, &Named { line: 1, path: "docs/adr/0050-generated-indexes.md".to_string(), include });
        assert!(may(false) && !may(true), "{file}");
    }
}

/// `page = "x.md"` in a help catalog names `docs/x.md`, which `cargo xtask help` reads.
fn help_page_problems(c: &Checkout) -> Vec<String> {
    let skipped = c.skipped();
    let mut pages = Vec::new();
    for file in c.at("docs/help").filter(|f| f.ends_with(".toml")) {
        let table: toml::Table = read(&c.root, file).parse().unwrap_or_else(|e| panic!("{file}: {e}"));
        pages.extend(table.get("page").and_then(toml::Value::as_str).map(|page| (file, format!("docs/{page}"))));
    }
    assert!(!pages.is_empty(), "no help catalog names a page: has the key moved?");
    pages.iter().filter(|(_, page)| skipped.contains(&page.as_str())).map(|(file, page)| format!("{file} fills {page}, which ci.yml skips")).collect()
}

#[test]
fn no_help_catalog_fills_a_skipped_page() {
    assert_none(help_page_problems(&Checkout::read()));
}

// ---- 4. the index workflow runs on what ci.yml skips ----

fn index_problems(c: &Checkout) -> Vec<String> {
    let list = c.indexes.list("push", "paths");
    let skipped: BTreeSet<&str> = c.skipped().into_iter().collect();
    let mut problems: Vec<String> = skipped
        .iter()
        .filter(|f| !any(list, f))
        .map(|f| format!("ci.yml skips {f} and indexes.yml does not run on a push that changes it"))
        .collect();
    // The check resolves these, so deleting one must run the check in one of the two workflows.
    let links = doc_links::checked_links(&c.root).unwrap().into_iter().filter_map(|l| Some((format!("{}:{}", l.file, l.link.line), l.resolved?)));
    let coming = doc_links::coming_adrs(&c.root).unwrap().into_iter().map(|l| (format!("{}:{}", doc_links::COMING, l.line), l.target));
    let targets: Vec<(String, String)> = links.chain(coming).collect();
    assert!(targets.len() > 100, "the index check follows {} links", targets.len());
    for (at, target) in &targets {
        let missed = c.at(target).find(|f| skipped.contains(f) && !any(list, f));
        problems.extend(missed.map(|f| format!("{at} links to {f}, whose deletion runs neither ci.yml nor indexes.yml")));
    }
    problems
}

#[test]
fn the_index_workflow_runs_on_every_skipped_file_and_link_target() {
    assert_none(index_problems(&Checkout::read()));
}

// ---- 5. the website workflow runs on what the site reads ----

/// The Markdown pages the website publishes from outside `site/`, from the content mounts of `site/hugo.toml`.
fn website_pages(c: &Checkout) -> Vec<String> {
    let config: toml::Table = read(&c.root, "site/hugo.toml").parse().unwrap();
    let mut pages = Vec::new();
    for mount in config["module"]["mounts"].as_array().unwrap() {
        let text = |key: &str| mount.get(key).and_then(toml::Value::as_str).unwrap_or_default();
        let Some(source) = text("source").strip_prefix("../").filter(|_| text("target").starts_with("content/")) else { continue };
        let patterns: Vec<&str> = mount.get("files").and_then(toml::Value::as_array).into_iter().flatten().filter_map(toml::Value::as_str).collect();
        pages.extend(c.at(source).filter(|f| {
            let name = f[source.len()..].trim_start_matches('/');
            patterns.is_empty() || patterns.iter().any(|p| glob::matches(p, name).unwrap())
        }));
    }
    assert!(pages.contains(&"docs/user-guide.md") && pages.iter().any(|p| p.starts_with("docs/releases/v")), "{pages:?}");
    pages.into_iter().map(str::to_string).collect()
}

/// The Features section of the README, cut as `site/layouts/features/single.html` cuts it.
fn features(readme: &str) -> &str {
    let (_, rest) = readme.split_once("\n## Features\n").expect("README.md has a Features section");
    rest.split("\n## ").next().unwrap_or(rest)
}

fn website_problems(c: &Checkout) -> Vec<String> {
    let pages = website_pages(c);
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut add = |file: &str, folder: &str, links: Vec<Link>| {
        for link in links {
            // The website reads a target that starts with `/` from the repository root.
            let (folder, target) = match link.target.strip_prefix('/') {
                Some(rest) => ("", rest.split(['#', '?']).next()),
                None => (folder, link.path()),
            };
            let Some(target) = target else { continue };
            let path = doc_links::resolve(folder, target).unwrap_or_else(|| panic!("{file}: {target} leaves the repository"));
            targets.push((file.to_string(), path));
        }
    };
    for page in &pages {
        add(page, page.rsplit_once('/').map_or("", |(folder, _)| folder), doc_links::links(&read(&c.root, page)));
    }
    let readme = read(&c.root, "README.md");
    add("README.md (Features)", "", doc_links::links(features(&readme)));
    add(doc_links::COMING, "", doc_links::coming_adrs(&c.root).unwrap());
    assert!(targets.iter().any(|(file, _)| file == doc_links::COMING), "coming.toml names no ADR: has the key moved?");
    let sources = pages.into_iter().chain(["README.md", "docs/news.toml"].map(String::from)).chain(c.at("site").map(str::to_string));
    targets.extend(sources.map(|page| ("the site itself".to_string(), page)));

    let list = c.pages.list("push", "paths");
    let missed = targets.iter().filter_map(|(file, target)| Some((file, c.at(target).find(|f| !any(list, f))?)));
    missed.map(|(file, f)| format!("{file} links to or is built from {f}, and pages.yml does not run on a push that changes it")).collect()
}

#[test]
fn the_website_workflow_runs_on_every_page_and_link_target() {
    assert_none(website_problems(&Checkout::read()));
}

// ---- 6. the asset gate ----

/// `cargo xtask assets` lists every tracked file, so a picture or sound must run `ci.yml` wherever it is.
fn asset_problems(c: &Checkout) -> Vec<String> {
    let asset = |f: &&str| f.rsplit_once('.').is_some_and(|(_, e)| crate::ASSET_EXT.contains(&e.to_ascii_lowercase().as_str()));
    c.skipped().into_iter().filter(asset).map(|f| format!("ci.yml skips {f}, which `cargo xtask assets` wants a row for")).collect()
}

#[test]
fn no_skipped_file_is_an_asset() {
    assert_none(asset_problems(&Checkout::read()));
}

/// A picture that does not exist yet must run `ci.yml` too, in any folder that holds a skipped file.
#[test]
fn a_new_picture_beside_a_skipped_file_would_not_be_skipped() {
    let c = Checkout::read();
    let folders: BTreeSet<&str> = c.skipped().iter().filter_map(|f| f.rsplit_once('/').map(|(folder, _)| folder)).collect();
    for folder in folders {
        for extension in crate::ASSET_EXT {
            let picture = format!("{folder}/new.{extension}");
            assert!(!any(c.ci.list("push", "paths-ignore"), &picture), "ci.yml would skip {picture}");
        }
    }
}

/// Only the release notes themselves are skipped under `docs/releases/`, not a picture or data beside them.
#[test]
fn a_file_beside_the_release_notes_runs_ci_unless_it_is_markdown() {
    let c = Checkout::read();
    for event in ["push", "pull_request"] {
        let list = c.ci.list(event, "paths-ignore");
        assert!(any(list, "docs/releases/v9.9.9.md"), "{event}: a release note is skipped");
        for file in ["docs/releases/v9.9.9.png", "docs/releases/images/mixer.webp", "docs/releases/demo.wav", "docs/releases/data.json"] {
            assert!(!any(list, file), "{event}: ci.yml would skip {file}");
        }
    }
}

// ---- negative controls ----

/// Each check fails when the filter it guards is wrong. The lists are the real ones with one pattern changed.
#[test]
fn each_check_fails_when_its_filter_is_wrong() {
    const BOTH: &[&str] = &["push", "pull_request"];
    let fails = |problems: Vec<String>, needle: &str| assert!(problems.iter().any(|p| p.contains(needle)), "wanted {needle}: {problems:#?}");
    let c = Checkout::read();

    let ci = c.ci.with(&["push"], "NOTICE");
    fails(list_problems(&Checkout { ci, ..c.clone() }), "ci.yml: the push and pull_request `paths-ignore` lists differ: [\"NOTICE\"]");
    let rt = c.rt.with(&["pull_request"], "NOTICE");
    fails(list_problems(&Checkout { rt, ..c.clone() }), "rt.yml: the push and pull_request `paths` lists differ");

    let folders = realtime_folders(&c);
    for (pattern, needle) in
        [(".gitattributes", "does not run on .gitattributes"), ("crates/time/**", "add 'crates/time/**'"), ("**/Cargo.toml", "Cargo.toml")]
    {
        assert_ne!(c.rt.without(pattern).list("push", "paths"), c.rt.list("push", "paths"), "{pattern} is in rt.yml");
        fails(realtime_problems(&Checkout { rt: c.rt.without(pattern), ..c.clone() }, &folders), needle);
    }

    let help = Checkout { ci: c.ci.with(BOTH, "docs/help/**"), ..c.clone() };
    fails(reader_problems(&help), "crates/ui-studio/src/help/catalog.rs");
    fails(index_problems(&help), "ci.yml skips docs/help/");
    let docs = Checkout { ci: c.ci.with(BOTH, "docs/**"), ..c.clone() };
    fails(reader_problems(&docs), "docs/shortcuts.md");
    fails(help_page_problems(&docs), "docs/troubleshooting.md");
    fails(asset_problems(&docs), "docs/images/");

    let without_step = |job: &str| {
        let (before, after) = c.index_workflow.split_once(job).unwrap();
        Checkout { index_workflow: format!("{before}{job}{}", after.replacen(&format!("      {GUARD_STEP}\n"), "", 1)), ..c.clone() }
    };
    fails(guard_problems(&without_step("  validate:\n")), "the job validate lacks the step");
    fails(guard_problems(&without_step("  regenerate:\n")), "the job regenerate lacks the step");
    let conditional = c.index_workflow.replace(GUARD_STEP, &format!("{GUARD_STEP}\n        if: false"));
    fails(guard_problems(&Checkout { index_workflow: conditional, ..c.clone() }), "the job validate lacks the step");
    let indexes = c.indexes.without(".github/workflows/**");
    fails(guard_problems(&Checkout { indexes: indexes.clone(), ..c.clone() }), "a push that changes .github/workflows/indexes.yml");
    let ci = c.ci.with(BOTH, "**");
    fails(index_problems(&Checkout { ci, ..c.clone() }), "ci.yml skips Cargo.toml");
    let ci = c.ci.with(BOTH, ".github/workflows/**");
    fails(index_problems(&Checkout { ci, indexes, ..c.clone() }), "ci.yml skips .github/workflows/ci.yml");

    let indexes = c.indexes.without("docs/contributing/evidence/**");
    fails(index_problems(&Checkout { indexes, ..c.clone() }), "docs/contributing/evidence/gates.md");
    let pages = c.pages.without("docs/**").with(&["push"], "docs/*.md").with(&["push"], "docs/releases/**");
    fails(website_problems(&Checkout { pages, ..c.clone() }), "site/data/coming.toml links to or is built from docs/adr/");
}

/// The problems after one edit of a workflow file. A form the reader refuses is a problem.
fn after_edit(c: &Checkout, workflow: &str, from: &str, to: &str) -> Vec<String> {
    let text = read(&c.root, &format!(".github/workflows/{workflow}"));
    let edited = text.replacen(from, to, 1);
    assert_ne!(edited, text, "{workflow} has {from}");
    let triggers = match workflow::triggers(&edited) {
        Ok(triggers) => triggers,
        Err(e) => return vec![e],
    };
    let mut c = c.clone();
    match workflow {
        "ci.yml" => c.ci = triggers,
        "rt.yml" => c.rt = triggers,
        _ => (c.indexes, c.index_workflow) = (triggers, edited),
    }
    let mut problems = list_problems(&c);
    problems.extend(event_problems(&c));
    problems.extend(guard_problems(&c));
    problems
}

/// Every edit here keeps a workflow from running, or keeps a failure of these tests from showing.
#[test]
fn an_edit_that_narrows_or_disables_a_workflow_is_a_problem() {
    let c = Checkout::read();
    let pull = "  pull_request:\n";
    let pull_job = "    if: github.event_name == 'pull_request'\n";
    let limit = "    timeout-minutes: 15\n";
    let step = format!("      {GUARD_STEP}\n");
    let after = |line: &str, added: &str| (line.to_string(), format!("{line}{added}"));
    let edits = [
        ("indexes.yml", (pull.to_string(), "  pull_request: { paths: ['xtask/**'] }\n".to_string())),
        ("indexes.yml", after(pull, "      paths:\n        - 'xtask/**'\n")),
        ("indexes.yml", after(pull, "    types: [closed]\n")),
        ("indexes.yml", ("branches: [main]".to_string(), "branches: [none]".to_string())),
        ("indexes.yml", after(&step, "        # a note\n        if: false\n")),
        ("indexes.yml", after(&step, "\n        if: false\n")),
        ("indexes.yml", after(&step, "        || true\n")),
        ("indexes.yml", after(pull_job, "      && false\n")),
        ("indexes.yml", after(limit, "    continue-on-error: true\n")),
        ("indexes.yml", after(limit, "    strategy:\n      matrix:\n        x: []\n")),
        ("indexes.yml", after(limit, "    defaults:\n      run:\n        working-directory: site\n")),
        ("indexes.yml", after(limit, "    needs: regenerate\n")),
        ("indexes.yml", after("\n", "defaults:\n  run:\n    shell: echo {0}\n")),
        ("indexes.yml", after("  CARGO_TERM_COLOR: always\n", "  CARGO_ALIAS_XTASK: version\n")),
        ("indexes.yml", ("if: github.event_name == 'pull_request'".to_string(), "if: false".to_string())),
        ("ci.yml", after(pull, "    types: [closed]\n")),
        ("ci.yml", after(pull, "    branches: [none]\n")),
        ("ci.yml", ("branches: [main]".to_string(), "branches: [none]".to_string())),
        ("rt.yml", after(pull, "    types: [closed]\n")),
    ];
    let accepted = edits.iter().filter(|(workflow, (from, to))| after_edit(&c, workflow, from, to).is_empty());
    assert_none(accepted.map(|(workflow, (_, to))| format!("{workflow} may say:\n{to}")).collect());
}

/// Both workflows that run these tests would go with the folder, so the rule does not lean on another check.
#[test]
fn a_workflow_or_a_source_of_these_tests_is_never_skipped() {
    let c = Checkout::read();
    for (pattern, file) in [(".github/workflows/**", ".github/workflows/ci.yml"), ("xtask/**", "xtask/Cargo.toml")] {
        let problems = guard_problems(&Checkout { ci: c.ci.with(&["push", "pull_request"], pattern), ..c.clone() });
        assert!(problems.iter().any(|p| p.starts_with(&format!("ci.yml skips {file}"))), "{pattern}: {problems:?}");
    }
}
