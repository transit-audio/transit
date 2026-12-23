# What CI may skip

`ci.yml` skips a push or pull request only when every changed file matches its `paths-ignore` list.
A file belongs on that list only when no build and no behavioral test reads it, and every other check
that reads it runs in another workflow. Add the row here before adding the path there; a test holds the
lists to this rule (see [below](#the-test-that-guards-the-filters)). Line numbers are as of main at
84243ad0.

## A push or pull request of more than 3,000 files

GitHub compares a path filter with the first 3,000 changed files only
([workflow syntax](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax)).
When a larger change has no file that starts the workflow among those, the workflow does not run, whatever
the rest holds. This repository has more than 4,000 files, so a mass rename or an update of the vendored
sources can reach the limit. For such a change, start `ci.yml`, `rt.yml`, `indexes.yml` and `pages.yml` by
hand (`workflow_dispatch`) on the pushed commit.

## Skipped

| Path | Who reads it | Checked by |
|---|---|---|
| `docs/adr/**.md`, `docs/escapes/**.md`, `docs/known-issues/**.md` | `xtask/src/indexes.rs` (entries parsed) and `xtask/src/doc_links.rs` (links out of and into these folders resolved). The website build looks up the files that its pages, the README Features section and `data/coming.toml` link to (`site/hugo.toml:73`, `site/layouts/_partials/resolve-link.html`). | `indexes.yml` (entries and links: every pull request and pushes to main); `pages.yml` (links from the website's pages: pushes to main) |
| `docs/releases/**.md` | The website build (`site/hugo.toml:67`) publishes the notes; `.github/workflows/release.yml:492` copies `docs/releases/vX.Y.Z.md` into the release body, only at a tag; the link check reads their links into the three folders above. | `pages.yml` on pushes to main; `indexes.yml` for the links; see the limit below |
| `docs/news.toml` | The website build only (`site/hugo.toml:88`, `site/layouts/_partials/news-entries.html`). | `pages.yml` on pushes to main |
| `docs/contributing/evidence/**.md` | Links only: README.md, CONTRIBUTING.md, ADRs, escape records and the known-issues README. | `indexes.yml`, for a link from the three folders above; nothing for a link from README.md or CONTRIBUTING.md |
| `docs/design/language/mockups/**.html`, `docs/design/language/mockups/**/canvas.json` | Named in source comments; no check opens them. | `indexes.yml`, for a link from the three folders above |
| `docs/design/*.html` | Links from ADRs only. | `indexes.yml`, for a link from the three folders above |
| `.github/ISSUE_TEMPLATE/**.yml` | GitHub's issue forms only. | `indexes.yml`, for a link from the three folders above |

The patterns name extensions on purpose. `cargo xtask assets` (`xtask/src/main.rs:302-332`) lists
every tracked file and wants an ATTRIBUTION.md row for each image, font and audio file, so a new
picture in one of these folders must still run CI.

No job of `ci.yml` reads a release note or `docs/news.toml`: the Rust sources, build scripts, `cargo xtask`
gates, packaging scripts and workflow steps were searched for both names, for `releases` in a path, and for
code that lists a folder of `docs/`. `cargo xtask assets` lists every file but looks only at its asset types,
so a picture under `docs/releases/` still runs CI.

**Limit: what checks a release note before its tag.** `release.yml` reads the note only when the tag is
pushed. Before that, the website build checks its links and layout on the push to `main` that adds it. On a
pull request only its links into the ADRs, escape records and known issues are checked (`indexes.yml`);
nothing builds the page. The same holds for `docs/news.toml`, whose required fields the website build checks.

## Runs CI: read by something

| Path | Read by | Tested by |
|---|---|---|
| `docs/help/*.toml` | `crates/ui-studio/src/help/catalog.rs:15-48` (compiled in), `texture_synth_panel/text_tests.rs:160`, `xtask/src/help.rs:167-177` | `ci.yml`: build, tests, `xtask help` |
| `docs/troubleshooting.md`, and any page a help entry names with `page` | `xtask/src/help.rs:193-212`; `site/hugo.toml:64` | `ci.yml`: `xtask help`; `pages.yml` on push |
| `docs/building.md`, `docs/releasing.md` | `apps/transit/src/cli.rs:365-375` | `ci.yml`: tests |
| `docs/shortcuts.md` | `crates/ui-studio/src/shortcut_map_tests.rs:26`; `site/hugo.toml:61` | `ci.yml`: tests; `pages.yml` on push |
| `docs/design/language/tokens.json` | `crates/ui-studio/src/tokens_tests.rs:12`, `widgets/level_meter_tests.rs:106` | `ci.yml`: tests |
| `docs/benchmarks/`, `docs/contributing/knowledge/`, `docs/user-guide.md` | Targets of links in ADRs, escape records and known issues, which must resolve (`xtask/src/doc_links.rs`); the user guide is also a site page (`site/hugo.toml:58`) | `ci.yml`: `indexes --validate` |
| `docs/images/` | `cargo xtask assets`; images shown by README.md | `ci.yml`: `xtask assets` |
| `README.md`, `ATTRIBUTION.md` | `crates/ui-studio/src/about_splash_tests.rs:131-132`; `xtask/src/main.rs:312` (ATTRIBUTION); `site/layouts/features/single.html:5` (README) | `ci.yml`: tests, `xtask assets` |
| `xtask/tests/fixtures/indexes/` | `xtask/src/indexes_tests.rs` | `ci.yml`: tests |
| `LICENSE-APACHE`, `LICENSE-MIT`, `NOTICE` | `packaging/env.sh:51`, `packaging/windows/package.ps1:113`, `release.yml:180` and `:223` | `release.yml` only |

## Runs CI: no reader found, not skipped

These are not documentation directories of their own, so they stay in CI: the other files directly
in `docs/` (`architecture.md`, `assistant-access.md`, `control-protocol.md`, `mcp.md`,
`principles.md`, `roadmap.md`), `docs/contributing/README.md` and `agents.md`, the root
`AGENTS.md`, `CLAUDE.md` and `CONTRIBUTING.md`, and the Markdown beside the code (`crates/`,
`packaging/`, `assets/`, `site/`).

`.gitattributes` is not skipped either: it sets the bytes a checkout holds.

## Which links are checked

Two checks follow links:

- The index check (`xtask/src/doc_links.rs`, part of `cargo xtask indexes --validate` and `--check`)
  follows every relative link written in a Markdown file under `docs/adr/`, `docs/escapes/` or
  `docs/known-issues/` (outside the generated README tables), every link from any other Markdown file
  into those three folders, and the `adr` paths of `site/data/coming.toml`. It reports each broken
  link with its file, line and target. It skips vendored code, the test fixtures, and anything in a
  code fence or an inline code span. A target must be a file or folder that git lists, under exactly
  that name: Windows and most macOS disks ignore upper and lower case and Linux does not, so the check
  compares the case itself and gives the same answer everywhere. A file git ignores satisfies no link.
- The website build, on pushes to `main` only, checks the links of the pages it publishes (the user
  guide, shortcuts, troubleshooting, `docs/releases/v*.md`), of the README Features section, and the
  `adr` paths of `site/data/coming.toml`. It publishes no ADR or escape page.

What catches a deleted or renamed ADR, by where the link to it is written:

| Link written in | On a pull request | On a push to main |
|---|---|---|
| an ADR, an escape record, a known issue, or the text of their READMEs | `indexes.yml` | `indexes.yml` |
| any other Markdown file: README.md, the user guide, a release note, a page under `docs/` or `crates/` | `indexes.yml` | `indexes.yml`; `pages.yml` too for the published pages and README Features |
| `site/data/coming.toml` | `indexes.yml` | `indexes.yml` and `pages.yml` |
| a generated table row | nothing: `main` writes the table again | `indexes.yml` removes the row |
| a source comment, a website template, or an `https://github.com/` address | nothing | nothing |

A deleted escape record or known issue is caught the same way. A link between two pages that are both
outside the three folders is not followed, except by the website build for its own pages.

## Link targets

A link in an ADR, an escape record or a known issue may point anywhere in the repository. When a push
deletes the target, `indexes.yml` runs for the paths in its `paths` list, which holds everything
`ci.yml` skips, and `ci.yml` (`indexes --validate`) runs for every other path. So the `indexes.yml`
list must always hold every path `ci.yml` skips. Today the ADRs and escape records link to:

| Location | A push that changes it runs |
|---|---|
| `docs/adr/`, `docs/escapes/`, `docs/known-issues/`, `docs/contributing/evidence/` | `indexes.yml` |
| `docs/design/` | `indexes.yml`, and `ci.yml` for its Markdown and `tokens.json` |
| `docs/benchmarks/`, `docs/contributing/knowledge/` | `ci.yml` and `indexes.yml` |
| `docs/roadmap.md`, `ATTRIBUTION.md`, `CONTRIBUTING.md`, `crates/` | `ci.yml` |

That a rename is covered the same way is to be confirmed by a trial: GitHub's documentation does not
say whether a path filter sees a renamed file under its old name. The same holds for a file moved from
a path that runs CI into a skipped one.

## The test that guards the filters

`ci_path_filters_cover_every_reader` is the test module `xtask/src/ci_path_filters.rs`
(`cargo test -p xtask ci_path_filters`). It reads the workflow files of the checkout, so an edit to a
filter is tested like code. It runs with all tests in `ci.yml`, and on its own in both jobs of
`indexes.yml`: on every pull request, and on every push to `main` that changes a workflow or a file
`ci.yml` skips. So a push of skipped files is judged at once, and a filter cannot skip the test that
judges it. It fails when:

- the push and pull request lists of `ci.yml` or of `rt.yml` differ;
- `rt.yml` misses a path dependency of the crates it builds, a `Cargo.toml`, `.gitattributes` or a
  settings file;
- Rust source, a script or a workflow names a file `ci.yml` skips, or a folder that holds one, and the
  test's own list of allowed names has no row for it; or a help catalog fills such a page;
- `ci.yml` skips a file that `indexes.yml` does not run on, or a link the index check follows has such a
  target;
- `pages.yml` misses a page of the website, or a file that a published page, README Features or
  `coming.toml` links to;
- `ci.yml` skips a file of a type that `cargo xtask assets` lists;
- `indexes.yml` no longer runs these tests in both jobs, puts a condition or any filter in front of them on
  pull requests, or does not run on a push that changes a workflow.

What it does not catch:

- **A new reader that builds its path at run time.** The test finds a path that is written out: in an
  `include_str!`, in one string, or in a chain of `join` calls with fixed names. It does not find a file
  read through a folder kept in a variable, a name read from data, or a walk that starts above `docs/`.
  Such a reader needs its row on this page, and its path off the skip list, by hand.
- **A path in a Rust string that also holds a space**, such as a whole command line: it is taken for prose.
- **A path in a file type the test does not scan.** It scans Rust, shell, PowerShell, Python, JavaScript,
  YAML, TOML, WiX and `.in` files, outside `docs/` and `site/`. It does not scan `.html`, `.json` and the
  rest.
- **One change that disables both places the test runs in.** A change that takes the step out of
  `indexes.yml` is caught by `ci.yml`, and a change that makes `ci.yml` skip itself is caught by
  `indexes.yml`. A change that does both at once is judged by neither: only its reviewer sees it.
- Whether GitHub matches a renamed file under its old name (see above).

## The website workflow

`pages.yml` runs on pushes to `main` that touch `site/`, `README.md`, `ATTRIBUTION.md`, `docs/` or the
workflow itself: the sources of the site and every current link target of the published pages. It has
no pull request trigger. A new link from a published page to a file elsewhere needs that path added.

## The Realtime workflow

`rt.yml` builds and tests `transit-rt` and `transit-mix` on four runners and runs
`cargo xtask rt-targets`. Its `paths` list is the directories of those two crates, of every workspace
path dependency they build (from `cargo metadata`, with their own development dependencies) and of
`xtask`, plus the cargo and clippy settings, every `Cargo.toml` (cargo loads all workspace members),
`.gitattributes` (it sets the checkout bytes of the mix offline goldens and the vendored libopus) and
the workflow itself. Reads across crates fall inside
those directories: `crates/mix/tests/common/sched.rs:211-214` and `render_graph.rs:415` read
`crates/model/tests/corpus`, and several mix tests build the fixture crates under
`crates/clap-host/tests/fixture` and `crates/vst3-host/tests/fixture`. A new path dependency, or a
test that reads a file elsewhere, needs its path added in both lists; the guard test fails for a new
path dependency, and cannot see the test that reads elsewhere.
