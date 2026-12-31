//! The checks of `cargo xtask ci-filters` on this checkout, and a control for each: the check fails when what it guards
//! is broken.

use super::*;

fn checkout() -> Checkout {
    Checkout::read(&crate::root()).unwrap()
}

/// What the check called `name` finds, taken from the list the command runs.
fn problems(name: &str, c: &Checkout) -> Vec<String> {
    let (_, find) = CHECKS.iter().find(|(check, _)| *check == name).unwrap_or_else(|| panic!("the command has no check {name}"));
    find(c).unwrap_or_else(|e| vec![e])
}

fn assert_none(problems: Vec<String>) {
    assert!(problems.is_empty(), "{} problem(s), see docs/contributing/evidence/ci-path-filters.md:\n{}", problems.len(), problems.join("\n"));
}

/// One test for each check, and their list.
macro_rules! each_check_passes {
    ($($test:ident: $check:literal,)*) => {
        $(#[test]
        fn $test() {
            assert_none(problems($check, &checkout()));
        })*
        const TESTED: &[&str] = &[$($check),*];
    };
}

each_check_passes! {
    the_push_and_pull_request_lists_are_identical: "lists",
    each_workflow_starts_on_exactly_the_pinned_events_and_paths: "events",
    the_index_workflow_runs_the_checks_on_every_pull_request_and_workflow_change: "guard",
    ci_never_skips_what_decides_how_it_builds_and_judges: "own inputs",
    the_realtime_workflow_runs_on_everything_its_jobs_build: "realtime",
    no_source_script_or_workflow_names_a_skipped_file: "readers",
    every_allowed_name_of_a_skipped_file_is_still_there: "stale rows",
    no_help_catalog_fills_a_skipped_page: "help pages",
    the_index_workflow_runs_on_every_skipped_file_and_link_target: "index",
    the_website_workflow_runs_on_every_page_and_link_target: "website",
    no_skipped_file_is_an_asset: "assets",
    a_new_picture_beside_a_skipped_file_would_not_be_skipped: "new pictures",
    a_file_beside_the_release_notes_runs_ci_unless_it_is_markdown: "release notes",
}

/// A check cannot leave the command, or join it, without its test.
#[test]
fn the_command_runs_exactly_the_tested_checks() {
    assert_eq!(CHECKS.iter().map(|(name, _)| *name).collect::<Vec<_>>(), TESTED);
}

/// The command fails on a problem, on a check that cannot look, and on a workflow it cannot read.
#[test]
fn the_command_fails_and_names_each_problem() {
    let c = checkout();
    let ci = c.ci.with(&["push"], "NOTICE");
    let error = judge(&Checkout { ci, ..c.clone() }).unwrap_err();
    assert!(error.contains("\nlists: ci.yml: the push and pull_request `paths-ignore` lists differ: [\"NOTICE\"]"), "{error}");
    let error = judge(&Checkout { files: Vec::new(), ..c }).unwrap_err();
    assert!(error.contains("\nreaders: could not look: ci.yml skips nothing"), "{error}");
    let empty = transit_test_support::TestDir::created("ci-filters");
    assert!(run(empty.path()).is_err());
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

// ---- negative controls ----

/// Each check fails when the filter it guards is wrong. The lists are the real ones with one pattern changed.
#[test]
fn each_check_fails_when_its_filter_is_wrong() {
    const BOTH: &[&str] = &["push", "pull_request"];
    let controlled = std::cell::RefCell::new(BTreeSet::new());
    let fails = |name: &'static str, c: &Checkout, needle: &str| {
        let problems = problems(name, c);
        assert!(problems.iter().any(|p| p.contains(needle)), "{name}: wanted {needle}: {problems:#?}");
        controlled.borrow_mut().insert(name);
    };
    let c = checkout();

    let ci = c.ci.with(&["push"], "NOTICE");
    fails("lists", &Checkout { ci, ..c.clone() }, "ci.yml: the push and pull_request `paths-ignore` lists differ: [\"NOTICE\"]");
    let rt = c.rt.with(&["pull_request"], "NOTICE");
    fails("lists", &Checkout { rt, ..c.clone() }, "rt.yml: the push and pull_request `paths` lists differ");

    for (pattern, needle) in [
        (".gitattributes", "does not run on .gitattributes"),
        ("crates/time/**", "add 'crates/time/**'"),
        // Of transit-playback alone, and a dependency only it brings.
        ("crates/playback/**", "add 'crates/playback/**'"),
        ("crates/midi-io/**", "add 'crates/midi-io/**'"),
        ("**/Cargo.toml", "Cargo.toml"),
    ] {
        assert_ne!(c.rt.without(pattern).list("push", "paths"), c.rt.list("push", "paths"), "{pattern} is in rt.yml");
        fails("realtime", &Checkout { rt: c.rt.without(pattern), ..c.clone() }, needle);
    }

    let help = Checkout { ci: c.ci.with(BOTH, "docs/help/**"), ..c.clone() };
    fails("readers", &help, "crates/ui-studio/src/help/catalog.rs");
    fails("index", &help, "ci.yml skips docs/help/");
    let docs = Checkout { ci: c.ci.with(BOTH, "docs/**"), ..c.clone() };
    fails("readers", &docs, "docs/shortcuts.md");
    fails("help pages", &docs, "docs/troubleshooting.md");
    fails("assets", &docs, "docs/images/");

    let without_step = |job: &str| {
        let (before, after) = c.index_workflow.split_once(job).unwrap();
        Checkout { index_workflow: format!("{before}{job}{}", after.replacen(&format!("      {GUARD_STEP}\n"), "", 1)), ..c.clone() }
    };
    fails("guard", &without_step("  validate:\n"), "the job validate lacks the step");
    fails("guard", &without_step("  regenerate:\n"), "the job regenerate lacks the step");
    let conditional = c.index_workflow.replace(GUARD_STEP, &format!("{GUARD_STEP}\n        if: false"));
    fails("guard", &Checkout { index_workflow: conditional, ..c.clone() }, "the job validate lacks the step");
    let indexes = c.indexes.without(".github/workflows/**");
    fails("guard", &Checkout { indexes: indexes.clone(), ..c.clone() }, "a push that changes .github/workflows/indexes.yml");
    let ci = c.ci.with(BOTH, "**");
    fails("index", &Checkout { ci, ..c.clone() }, "ci.yml skips Cargo.toml");
    let ci = c.ci.with(BOTH, ".github/workflows/**");
    fails("index", &Checkout { ci, indexes, ..c.clone() }, "ci.yml skips .github/workflows/ci.yml");

    let indexes = c.indexes.without("docs/contributing/evidence/**");
    fails("index", &Checkout { indexes, ..c.clone() }, "docs/contributing/evidence/gates.md");
    let pages = c.pages.without("docs/**").with(&["push"], "docs/*.md").with(&["push"], "docs/releases/**");
    fails("website", &Checkout { pages, ..c.clone() }, "site/data/coming.toml links to or is built from docs/adr/");

    let escapes = c.ci.without("docs/escapes/**.md");
    fails("stale rows", &Checkout { ci: escapes, ..c.clone() }, "ALLOWED lists docs/escapes in xtask/src/indexes.rs");
    let ci = c.ci.with(BOTH, "docs/escapes/**");
    fails("new pictures", &Checkout { ci, ..c.clone() }, "ci.yml would skip docs/escapes/new.png");
    let ci = c.ci.with(&["pull_request"], "docs/releases/**");
    fails("release notes", &Checkout { ci, ..c.clone() }, "ci.yml would skip docs/releases/data.json");
    let ci = c.ci.with(BOTH, "xtask/**");
    fails("own inputs", &Checkout { ci, ..c.clone() }, "ci.yml skips xtask/Cargo.toml, which it may never skip");
    fails("events", &Checkout { pages: c.rt.clone(), ..c.clone() }, "pages.yml starts on");

    let checks: BTreeSet<&str> = CHECKS.iter().map(|(name, _)| *name).collect();
    assert_eq!(*controlled.borrow(), checks, "each check has a control here");
}

/// The problems after one edit of a workflow file. A form the reader refuses is a problem.
fn after_edit(c: &Checkout, workflow: &str, from: &str, to: &str) -> Vec<String> {
    let text = read(&c.root, &format!(".github/workflows/{workflow}")).unwrap();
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
    ["lists", "events", "guard"].iter().flat_map(|name| problems(name, &c)).collect()
}

/// Every edit here keeps a workflow from running, or keeps a failure of these tests from showing.
#[test]
fn an_edit_that_narrows_or_disables_a_workflow_is_a_problem() {
    let c = checkout();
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
        // Copied from the job below it: every pull request would have main judged.
        (
            "indexes.yml",
            ("\n      - name: Install Rust\n".to_string(), "\n        with:\n          ref: main\n      - name: Install Rust\n".to_string()),
        ),
    ];
    let accepted = edits.iter().filter(|(workflow, (from, to))| after_edit(&c, workflow, from, to).is_empty());
    assert_none(accepted.map(|(workflow, (_, to))| format!("{workflow} may say:\n{to}")).collect());
}

/// Each alone, with `ci.yml` changed only.
#[test]
fn nothing_that_decides_how_ci_builds_and_judges_is_skipped() {
    let c = checkout();
    let table = [
        (".github/workflows/**", ".github/workflows/ci.yml"),
        (".github/actions/**", ".github/actions/windows-sign/action.yml"),
        ("xtask/**", "xtask/Cargo.toml"),
        (".cargo/*", ".cargo/config.toml"),
        ("Cargo.toml", "Cargo.toml"),
        ("crates/*/Cargo.toml", "crates/au-host/Cargo.toml"),
        ("*.lock", "Cargo.lock"),
        ("clippy.toml", "clippy.toml"),
        ("deny.toml", "deny.toml"),
        ("rustfmt.toml", "rustfmt.toml"),
        (".gitattributes", ".gitattributes"),
        ("rust-toolchain*", "rust-toolchain.toml"),
    ];
    for (pattern, file) in table {
        let problems = problems("own inputs", &Checkout { ci: c.ci.with(&["push", "pull_request"], pattern), ..c.clone() });
        assert!(problems.iter().any(|p| p.starts_with(&format!("ci.yml skips {file}"))), "{pattern}: {problems:?}");
    }
}

/// Two workflows edited together: `ci.yml` skips a file that no source names but a tool reads, and `indexes.yml` runs
/// on it. Two checks see it, so one of them can go wrong.
#[test]
fn a_build_setting_that_both_workflows_agree_to_skip_is_found_twice() {
    let c = checkout();
    for pattern in ["Cargo.lock", ".cargo/config.toml", "deny.toml"] {
        let ci = c.ci.with(&["push", "pull_request"], pattern);
        let edited = Checkout { ci, indexes: c.indexes.with(&["push"], pattern), ..c.clone() };
        let found: Vec<&str> = CHECKS.iter().map(|(name, _)| *name).filter(|name| !problems(name, &edited).is_empty()).collect();
        assert!(found.len() >= 2, "{pattern}: only {found:?} see it");
    }
}

/// A list changes only together with its copy here, whatever the pattern is.
#[test]
fn any_change_to_a_path_list_is_a_problem() {
    let c = checkout();
    let both = &["push", "pull_request"];
    let edits = [
        ("ci.yml", Checkout { ci: c.ci.with(both, "NOTICE"), ..c.clone() }),
        ("ci.yml", Checkout { ci: c.ci.without("docs/design/*.html"), ..c.clone() }),
        ("indexes.yml", Checkout { indexes: c.indexes.with(both, "NOTICE"), ..c.clone() }),
        ("rt.yml", Checkout { rt: c.rt.with(both, "NOTICE"), ..c.clone() }),
        ("pages.yml", Checkout { pages: c.pages.with(both, "NOTICE"), ..c.clone() }),
    ];
    let accepted = edits.iter().filter(|(name, c)| !problems("events", c).iter().any(|p| p.starts_with(name)));
    assert_none(accepted.map(|(name, _)| format!("a list of {name} may change")).collect());
}

/// The step says `cargo xtask`, so another meaning of it would run something else.
#[test]
fn another_meaning_of_cargo_xtask_is_a_problem() {
    let scratch = transit_test_support::TestDir::created("ci-filters-alias");
    std::fs::create_dir(scratch.path().join(".cargo")).unwrap();
    let c = Checkout { root: scratch.path().to_path_buf(), ..checkout() };
    let found = |config: &str| {
        std::fs::write(scratch.path().join(".cargo/config.toml"), config).unwrap();
        problems("guard", &c)
    };
    assert_none(found(&format!("[alias]\nxtask = \"{XTASK}\"\n")));
    for config in ["[alias]\nxtask = \"version\"\n", "[alias]\n", ""] {
        assert!(found(config).iter().any(|p| p.starts_with(".cargo/config.toml: `cargo xtask` is")), "{config}");
    }
}
