# What CI may skip

`ci.yml` skips a push or pull request only when every changed file matches its `paths-ignore` list.
A file belongs on that list only when nothing reads it: no build, no test, no generator and no gate.
Add the row here before adding the path there. Line numbers are as of main at 84243ad0.

## Skipped

| Path | Why nothing reads it |
|---|---|
| `docs/contributing/evidence/**.md` | No build, test, generator or gate opens these files. README.md, CONTRIBUTING.md, escape records and the known-issues README link to them; no check follows those links. |
| `docs/design/language/mockups/**.html`, `docs/design/language/mockups/**/canvas.json` | Named only in source comments. |
| `docs/design/*.html` | The same: two mockups, read by nothing. |
| `.github/ISSUE_TEMPLATE/**.yml` | Read by GitHub's issue forms only. |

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
| `docs/adr/`, `docs/escapes/`, `docs/known-issues/` | `xtask/src/indexes.rs:459-494` (entries parsed; links in known-issue entries resolved, 203-222) | `ci.yml`: `indexes --validate`; `indexes.yml` |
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
