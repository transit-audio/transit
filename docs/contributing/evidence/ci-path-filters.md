# What CI may skip

`ci.yml` skips a push or pull request only when every changed file matches its `paths-ignore` list.
A file belongs on that list only when no build and no behavioral test reads it, and every other check
that reads it runs in another workflow. Add the row here before adding the path there. Line numbers
are as of main at 84243ad0.

## Skipped

| Path | Who reads it | Checked by |
|---|---|---|
| `docs/adr/**.md`, `docs/escapes/**.md`, `docs/known-issues/**.md` | `xtask/src/indexes.rs:459-494` (entries parsed; links in known-issue entries resolved, 203-222). The website build looks up the files its pages and `data/coming.toml` link to (`site/hugo.toml:73`, `site/layouts/_partials/resolve-link.html`). | `indexes.yml` (every pull request; pushes to main) and `pages.yml` (pushes to main) |
| `docs/contributing/evidence/**.md` | Links only: README.md, CONTRIBUTING.md, ADRs, escape records and the known-issues README. | `indexes.yml`, for a link from a known-issue entry; nothing for the other links |
| `docs/design/language/mockups/**.html`, `docs/design/language/mockups/**/canvas.json` | Named in source comments; no check opens them. | `indexes.yml`, for a link from a known-issue entry |
| `docs/design/*.html` | ADR links only. | `indexes.yml`, for a link from a known-issue entry |
| `.github/ISSUE_TEMPLATE/**.yml` | GitHub's issue forms only. | `indexes.yml`, for a link from a known-issue entry |

Links from ADRs and escape records are checked by nothing but the website build, for the pages it
publishes.

The patterns name extensions on purpose. `cargo xtask assets` (`xtask/src/main.rs:302-332`) lists
every tracked file and wants an ATTRIBUTION.md row for each image, font and audio file, so a new
picture in one of these folders must still run CI.

## Runs CI: read by something

| Path | Read by | Tested by |
|---|---|---|
| `docs/help/*.toml` | `crates/ui-studio/src/help/catalog.rs:15-48` (compiled in), `texture_synth_panel/text_tests.rs:160`, `xtask/src/help.rs:167-177` | `ci.yml`: build, tests, `xtask help` |
| `docs/troubleshooting.md`, and any page a help entry names with `page` | `xtask/src/help.rs:193-212`; `site/hugo.toml:64` | `ci.yml`: `xtask help`; `pages.yml` on push |
| `docs/building.md`, `docs/releasing.md` | `apps/transit/src/cli.rs:365-375` | `ci.yml`: tests |
| `docs/shortcuts.md` | `crates/ui-studio/src/shortcut_map_tests.rs:26`; `site/hugo.toml:61` | `ci.yml`: tests; `pages.yml` on push |
| `docs/design/language/tokens.json` | `crates/ui-studio/src/tokens_tests.rs:12`, `widgets/level_meter_tests.rs:106` | `ci.yml`: tests |
| `docs/benchmarks/`, `docs/contributing/knowledge/`, `docs/user-guide.md` | Targets of links in known-issue entries, which must resolve (`xtask/src/indexes.rs:203-222`); the user guide is also a site page (`site/hugo.toml:58`) | `ci.yml`: `indexes --validate` |
| `docs/releases/` | `site/hugo.toml:67`; `.github/workflows/release.yml:492` (release body) | `pages.yml` on push; `release.yml` on a tag |
| `docs/news.toml` | `site/hugo.toml:88` | `pages.yml` on push |
| `docs/images/` | `cargo xtask assets`; images shown by README.md | `ci.yml`: `xtask assets` |
| `README.md`, `ATTRIBUTION.md` | `crates/ui-studio/src/about_splash_tests.rs:131-132`; `xtask/src/main.rs:312` (ATTRIBUTION); `site/layouts/features/single.html:5` (README) | `ci.yml`: tests, `xtask assets` |
| `xtask/tests/fixtures/indexes/*.md` | `xtask/src/indexes_tests.rs:3-5` | `ci.yml`: tests |
| `LICENSE-APACHE`, `LICENSE-MIT`, `NOTICE` | `packaging/env.sh:51`, `packaging/windows/package.ps1:113`, `release.yml:180` and `:223` | `release.yml` only |

## Runs CI: no reader found, not skipped

These are not documentation directories of their own, so they stay in CI: the other files directly
in `docs/` (`architecture.md`, `assistant-access.md`, `control-protocol.md`, `mcp.md`,
`principles.md`, `roadmap.md`), `docs/contributing/README.md` and `agents.md`, the root
`AGENTS.md`, `CLAUDE.md` and `CONTRIBUTING.md`, and the Markdown beside the code (`crates/`,
`packaging/`, `assets/`, `site/`).

`docs/releases/` and `docs/news.toml` also stay, although the jobs in `ci.yml` do not read them.

## Links out of the known-issue entries

The link check resolves any path in the repository. Today the entries link outside the three folders
to `docs/benchmarks/`, `docs/contributing/knowledge/` and `docs/user-guide.md`. For any target, one of
two workflows runs when a push deletes or renames it: `indexes.yml` for the paths in its `paths` list
(those three and everything `ci.yml` skips), `ci.yml` (`indexes --validate`) for every other path. So
the `indexes.yml` list must always hold every path `ci.yml` skips.

## The Realtime workflow

`rt.yml` builds and tests `transit-rt` and `transit-mix` on four runners and runs
`cargo xtask rt-targets`. Its `paths` list is the directories of those two crates, of every workspace
path dependency they build (from `cargo metadata`, with their own development dependencies) and of
`xtask`, plus the cargo and clippy settings and the workflow itself. Reads across crates fall inside
those directories: `crates/mix/tests/common/sched.rs:211-214` and `render_graph.rs:415` read
`crates/model/tests/corpus`, and several mix tests build the fixture crates under
`crates/clap-host/tests/fixture` and `crates/vst3-host/tests/fixture`. A new path dependency, or a
test that reads a file elsewhere, needs its path added here and in both lists.
