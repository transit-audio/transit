# What CI may skip

`ci.yml` skips a push or pull request only when every changed file matches its `paths-ignore` list.
A file belongs on that list only when no build and no behavioral test reads it, and every other check
that reads it runs in another workflow. Add the row here before adding the path there; a gate holds the
lists to this rule (see [below](#the-gate-that-guards-the-filters)). Line numbers are as of main at
84243ad0.

## A push or pull request of more than 3,000 files

GitHub compares a path filter with the first 3,000 changed files only
([workflow syntax](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax)).
When a larger change has no file that starts the workflow among those, the workflow does not run, whatever
the rest holds. This repository has more than 4,000 files, so a mass rename or an update of the vendored
sources can reach the limit. For such a change, start the workflows by hand (`workflow_dispatch`). A start by
hand takes a branch or a tag, not a commit, and runs on its newest commit:

- `ci.yml` and `rt.yml` judge the branch or tag you choose.
- `indexes.yml` always judges the tip of `main`: its `regenerate` job checks out `main` whatever you choose.
  Start it after such a push to `main`. Starting it by hand on a branch proves nothing about that branch; a
  pull request needs no start, because `indexes.yml` has no path filter there.
- `pages.yml` builds and publishes the website: start it on `main` only.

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
  `docs/known-issues/` (outside the generated README tables), every relative link in any other Markdown
  file that resolves into those three folders, and the `adr` paths of `site/data/coming.toml`. It reports
  each broken link with its file, line and target. It skips vendored code, the test fixtures, and anything in a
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
outside the three folders is not followed, except by the website build for its own pages. That includes a
link meant for one of the folders that no longer resolves there because its page moved
([enforcement boundaries](#enforcement-boundaries)).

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

On pull requests, the skip list of `ci.yml` counts the old name of a renamed file as well as the new one
([enforcement boundaries](#enforcement-boundaries)). That a push to `main`, and the `paths` list of
`indexes.yml`, treat a rename the same way is expected but was not observed.

## The gate that guards the filters

`cargo xtask ci-filters` (`xtask/src/ci_path_filters.rs`) reads the workflow files of the checkout, so an
edit to a filter is tested like code. It runs in both jobs of `indexes.yml`: on every pull request, and on
every push to `main` that changes a workflow, `xtask/` or a file `ci.yml` skips. The tests of the same module
run in `ci.yml`: each runs one check of the command, and a control for each check breaks what it guards and
sees it fail. The command fails when:

- the push and pull request lists of `ci.yml` or of `rt.yml` differ;
- `ci.yml`, `indexes.yml`, `rt.yml` or `pages.yml` starts on another event than the pinned ones, or an event has
  another key, value or path list than the pinned one (`xtask/src/ci_path_filters/pinned.rs`), so any pattern
  added, removed or changed fails until it is made there too;
- `ci.yml` skips something that decides how it builds or judges: `Cargo.toml` anywhere, `Cargo.lock`, `.cargo/`,
  `rust-toolchain`, `clippy.toml`, `deny.toml`, `rustfmt.toml`, `.gitattributes`, `xtask/`, and `.github/` except
  the issue forms. No source names most of these files, so the check for readers cannot find them;
- `rt.yml` misses a path dependency of the crates it builds, a `Cargo.toml`, `.gitattributes` or a
  settings file;
- Rust source, a script or a workflow names a file `ci.yml` skips, or a folder that holds one, and the
  gate's own list of allowed names has no row for it; or a help catalog fills such a page. The test sources
  full of example paths may name any path, but not include a skipped file with `include_str!` or its siblings;
- `ci.yml` skips a file that `indexes.yml` does not run on, or a link the index check follows has such a
  target;
- `pages.yml` misses a page of the website, or a file that a published page, README Features or
  `coming.toml` links to;
- `ci.yml` skips a file of a type that `cargo xtask assets` lists;
- a job of `indexes.yml` lacks the plain step `cargo --locked xtask ci-filters`, or has another condition or key than
  today; the pull-request job gives its checkout inputs, which could make it judge `main` instead of the pull
  request (that job cannot see this itself; only the tests in `ci.yml` can:
  [enforcement boundaries](#enforcement-boundaries)); the workflow has another top-level key or variable than
  today; it does not run on a push that changes a workflow; or `cargo xtask` stands for something else in
  `.cargo/config.toml`.

It reads the workflow files in the one form they have now. Any other form, such as a list on one line or a
quoted key, is an error, so it cannot pass over a filter. A deliberate change to an event, a list, a key or a job is
made in the pinned tables of the module too.

The pinned lists say what the workflows run on. The other checks prove that those lists are right, and tell what a
list should be when a crate, a page or a link moves. When `ci.yml` skips a file that no workflow checks, the remedy
is to take the pattern out of `ci.yml`. Adding a build file to `indexes.yml` is never the remedy: that workflow does
not build or test it.

What it does not catch:

- **A new reader that builds its path at run time.** The gate finds a path that is written out: in an
  `include_str!`, in one string, or in a chain of `join` calls with fixed names. It does not find a file
  read through a folder kept in a variable, a name read from data, or a walk that starts above `docs/`.
  Such a reader needs its row on this page, and its path off the skip list, by hand.
- **A path in a Rust string that also holds a space**, such as a whole command line: it is taken for prose.
- **A path in a file the gate does not scan.** It scans Rust, shell, PowerShell, Python, JavaScript,
  YAML, TOML, WiX and `.in` files, outside `docs/` and `site/`. It does not scan `.html`, `.json` and the
  rest, or any vendored code.

### Changes that need independent review

The gate finds accidental configuration errors. It is not tamper-proof against changes to itself: a pull request
brings its own copy of the workflows and of the gate. A change to one of these is a change of qualification policy,
and an independent review qualifies it, not a green run:

- the workflow definitions in `.github/workflows/`;
- the gate's implementation, `xtask/src/ci_path_filters.rs` and its folder;
- its allow-lists and its pinned tables (`ALLOWED`, `EXAMPLES`, `pinned.rs`): the reason for a changed list belongs
  on this page;
- how the command is started: the step in `indexes.yml`, the `xtask` alias in `.cargo/config.toml`, and
  `xtask/Cargo.toml` and `xtask/src/main.rs`.

`ci.yml` and `indexes.yml` cover each other only in part. The step taken out of `indexes.yml` fails the tests in
`ci.yml`, and a trigger or path list changed in `ci.yml` fails the step in `indexes.yml`. A change that does both at
once is judged by neither, and a `ci.yml` that GitHub refuses for an error outside its triggers does not start, with
the gate still green.

The gate does not look for these either; the reviewer does:

- a check loosened, or removed together with its test and its control;
- a `ci.yml` or `rt.yml` that is invalid outside its triggers, or whose jobs do less;
- a cargo `runner` or compiler wrapper that hides an exit code, a `.cargo/config` beside `config.toml`, or another
  `[[bin]]` path in `xtask/Cargo.toml`;
- command text that is hidden or disabled: the step inside a quoted string of another step, a line that YAML and the
  gate read differently, or an earlier step that changes what a later one runs;
- swapped `name:` values of jobs, by which whoever merges tells the checks apart;
- `runs-on`, `timeout-minutes` or `concurrency` values that stall or cancel a run. They cannot turn it green, but on
  `main` a shared concurrency group can cancel the check.

`[skip ci]` in the message of the newest commit of a push, or of a pull request's head commit, skips both
workflows. It is never used on `main`.

Workflows required from outside the repository, and changes to the protection of the repository, are deferred.

## Enforcement boundaries

What the checks on this page enforce, and what they do not, as observed on 2026-12-23 in a trial that made
each accident on a draft pull request.

**Repository settings enforce no status check.** The check `indexes entries are valid` is required
([ADR 0050](../../adr/0050-generated-indexes.md), rule 6), and that requirement stands: whoever merges
enforces it by hand. GitHub does not currently prevent a merge when the check is absent or unsuccessful; the
[setup step](gates.md#generated-indexes-adr-0050) that would make it do so is not carried out, by the
maintainer's decision of 2026-12-25 ([who enforces the gates](gates.md#who-enforces-the-gates-on-main)). The
ruleset of `main` blocks deletion and force pushes, and there is no branch protection, so a red or missing
check of any workflow does not stop a merge at the GitHub level: whoever merges, or the landing procedure,
reads the results. The trial therefore could not show a check blocking a merge.

### Which workflow catches which accident

"indexes" is the pull-request job of `indexes.yml`. "Result not awaited" means that the `ci.yml` run started
and was canceled, so the trial says nothing about its outcome.

| Accident in a pull request | indexes | `ci.yml` |
|---|---|---|
| A pattern added to the skip list of `ci.yml` (`docs/roadmap.md`) | red | starts; its guard tests fail (seen with the fixed checkout, below) |
| `ci.yml` made to skip the workflow files, which decide how it builds | red | does not start |
| `Cargo.lock` skipped in all three places: both lists of `ci.yml` and the pinned table | red, by the rule on what may never be skipped | starts; result not awaited |
| A release note that links to a file `pages.yml` does not run on | red | does not start |
| A link written in the wrong case (in `README.md`) | red, by the link check | starts; result not awaited |
| An ADR deleted while a link to it remains | red, by the link check | does not start |
| The pull-request job made to check out a fixed branch, with `docs/roadmap.md` skipped in the same change | **green: misses both** | **red, by the guard's tests: the only catch** |
| A page moved so that its own relative links to ADRs break | **green: not followed** | starts; result not awaited. It runs the same link check |

The pinned table changed to match a wrong list was tried only with `Cargo.lock`. A change to it that no other
rule objects to is for [review](#changes-that-need-independent-review).

**The fixed checkout.** A job that checks out a fixed branch judges that branch, so it misses any defect of the
pull request, not only a filter edit. The guard's refusal of checkout inputs does not help in that job, because
the guard that runs is the branch's and reads the branch's `indexes.yml`. The trial used a temporary base branch
that held the guard. That `ref: main` behaves the same once `main` holds it is inferred; with a `main` that had
no `ci-filters` command, the job was red only because the command was missing. The tests in `ci.yml` catch it
late and not certainly: they are part of `cargo test --locked --workspace`, where the `xtask` tests come at the
end of a long run (red about 51 minutes after the job started, against a green indexes job after 45 seconds),
and the command stops at the first test binary that fails. A failure in an earlier step or test binary keeps
them from running. The red result was seen on Linux; the Windows and macOS jobs were canceled before they
reported those tests.

### Caught by neither workflow

- **An invalid `ci.yml`** (tried: an unknown top-level key). No `pull_request` run starts. GitHub records a
  failed run of event `push` with no jobs, which the pull request's check list does not show. indexes is green.
- **A skip marker** (`[skip ci]`) in the head commit message. No workflow starts, indexes included, and the
  check list is empty.

In both, the pull request shows as mergeable, and the only sign on the pull request itself is a short or empty
check list.

### Further limits

- **Moved pages.** A link in a page outside `docs/adr/`, `docs/escapes/` and `docs/known-issues/` is followed
  only while it still resolves into one of them. Move such a page and its own relative links into those folders
  can break without either check noticing. The website build catches this only for the pages it publishes.
- **Step order.** When `indexes --validate` fails, the later `cargo xtask ci-filters` step of the same job is
  skipped. The job is red, and filter problems show only after the links are fixed.
- **Renames.** The skip list of `ci.yml` counts the old name of a renamed file as well as the new one: moving a
  file into or out of a skipped folder starts CI, and a rename within a skipped folder does not. Seen on pull
  requests with pure renames.

### Cost, and what was not tried

In 22 green runs the guard step took a median of 0.86 seconds (it uses the binary that the step before it
built), and the whole indexes job a median of 56 seconds.

The trial did not cover push events on `main` (the guard holds the push lists equal to the pull request lists,
but no push was observed), the pass or fail of the canceled `ci.yml` and `rt.yml` runs, or a change of more
than 3,000 files.

## The website workflow

`pages.yml` runs on pushes to `main` that touch `site/`, `README.md`, `ATTRIBUTION.md`, `docs/` or the
workflow itself: the sources of the site and every current link target of the published pages. It has
no pull request trigger. A new link from a published page to a file elsewhere needs that path added.

## The Realtime workflow

`rt.yml` lints and tests `transit-rt`, `transit-mix` and `transit-playback` on four runners and runs
`cargo xtask rt-targets`. Its `paths` list is the directories of those three crates, of every workspace
path dependency they build (from `cargo metadata`, with their own development dependencies) and of
`xtask`, plus the cargo and clippy settings, every `Cargo.toml` (cargo loads all workspace members),
`.gitattributes` (it sets the checkout bytes of the mix offline goldens, the playback replay fixtures
and the vendored libopus) and the workflow itself. Reads across crates fall inside
those directories: `crates/mix/tests/common/sched.rs:211-214` and `render_graph.rs:415` read
`crates/model/tests/corpus`, several mix and playback tests build the fixture crates under
`crates/clap-host/tests/fixture` and `crates/vst3-host/tests/fixture`, and
`crates/playback/src/backend/cpal_convert_golden.rs` includes a source file of `crates/audio-wasapi`.

`transit-playback` joined the jobs because the playback crate runs the mix on the audio device and
`ci.yml` tests it on three runners only: in the feature set of a whole-workspace run on each, and on
Linux also with `transit-audio-jack` and `audio-bench` in the native JACK feature set, without the
System Audio simulations. It never tests it on the Intel Mac, and never in the feature set of
`transit-rt`, `transit-mix` and `transit-playback` alone. Here it is linted with all targets and
tested on the four runners, the Intel Mac included, in that feature set. Its path dependencies that the other two crates do not bring are in the lists:
`crates/audio-asio`, `crates/audio-backend`, `crates/audio-jack`, `crates/audio-wasapi`,
`crates/midi-io` and `crates/plugin-host`. A platform backend is listed on every runner, whichever
target builds it: the gate reads the manifests, not one target's build. A new path dependency, or a
test that reads a file elsewhere, needs its path added in both lists; the gate fails for a new
path dependency, and cannot see the test that reads elsewhere.

The `follow-read` job of `rt.yml` builds the release program on five runners and holds the machine code of the
audio callback's read of the follow slot to the rules of `cargo xtask follow-read` (`xtask/src/follow_read/rules.rs`).
The program is linked from more crates than the lists name, and the lists stay as they are: what decides the code of
that read is the playback crate, the pinned library in `Cargo.lock`, the profiles in `Cargo.toml` and the toolchain, and
each of those is in them. A change elsewhere cannot move the read into its callers: the source marks it never to be
inlined, and the gate fails when that attribute is gone. One that left the program with no direct call of the read
would be found at the next run the lists start, and at a release tag at the latest. The gate does not check this
paragraph.
