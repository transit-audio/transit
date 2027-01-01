# Contributing to transit

Issues are for defects: file a bug report with the form (one problem per report, with the output of
`transit --report`). Feature ideas go on the
[Ideas board](https://github.com/transit-audio/transit/discussions/categories/ideas), where an upvote
counts, and questions go to [Q&A](https://github.com/transit-audio/transit/discussions/categories/q-a)
or the Discord. An idea becomes an issue when it is picked up to be built.

Pull requests should be small, focused and written in the style of the code around them.

Before you open one, read the contributor docs and run the gates:

- Start at [`docs/contributing/README.md`](docs/contributing/README.md).
- How the engine and UI are built: [`docs/contributing/knowledge/README.md`](docs/contributing/knowledge/README.md).
- What counts as evidence, and the gate commands: [`docs/contributing/evidence/README.md`](docs/contributing/evidence/README.md).
- Known issues: [`docs/known-issues/README.md`](docs/known-issues/README.md). Build notes: [`docs/building.md`](docs/building.md).

## Gate commands

The local gates. `ci.yml` runs the same commands except where a line says otherwise, and it adds a few
that are named below the list. CI pins Rust 1.99.1; run the gates on the same version (`rustc --version`).
See [the toolchain rule](docs/contributing/evidence/hardware-and-ci.md#rust-toolchain).

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked -p transit-mix -p transit-plugin-host -p transit-dsp -p transit-rt -p transit-playback -- -D warnings   # lib targets only: the `testing` feature stays off (#215)
cargo test --locked --workspace --no-fail-fast   # CI leaves out --no-fail-fast, so it stops at the first test binary that fails
cargo test -p transit-rt --release   # required for a code landing, which runs it; no CI workflow does
cargo xtask layers      # crate layering and the no-UI-below-L6 rule; includes file-size and temp-dirs
cargo xtask feature-leaks   # part of the workspace never builds a dependency again with other features
cargo xtask assets      # every bundled asset has a row in ATTRIBUTION.md
cargo xtask timing      # timing assertions in tests that depend on the clock or the scheduler
cargo xtask file-size   # no Rust file over 1500 lines; CI runs it as part of layers
cargo xtask temp-dirs   # rejects a direct system temp directory call in tests; CI runs it as part of layers
cargo xtask ci-filters  # CI skips only files that nothing reads and another workflow checks (docs/contributing/evidence/ci-path-filters.md); run by indexes.yml, not ci.yml
cargo xtask help        # the in-app help catalog matches docs/help (`cargo xtask help --write` refreshes the generated sections)
cargo xtask indexes --validate   # the known-issue and escape entry files are well formed, and links into and out of the index folders resolve (ADR 0050)
cargo xtask indexes --check      # the generated tables match the entry files; a pull request that only adds an entry file skips this (main regenerates); CI runs it only on main, in indexes.yml
cargo check --locked --target thumbv7em-none-eabihf --no-default-features -p transit-instrument-core   # Tier B bare-metal check (ADR 0037), shown for one crate as the example: run every command of the step "Bare-metal library check" in ci.yml; `rustup target add thumbv7em-none-eabihf` once
cargo xtask rt-targets   # only when crates/rt or crates/mix changed; run by rt.yml, not ci.yml
cargo xtask follow-read  # the audio callback's read of the follow slot in the linked release program: sixteen counted attempts of plain loads, no call, no locked instruction; builds the release program and needs `rustup component add llvm-tools`; run by rt.yml, not ci.yml
```

CI also runs these, which the list leaves out:

- on Windows, Linux and macOS, `cargo check --locked -p transit-clap-host -p transit-vst3-host --lib`;
- on Windows, the tooling script checks (`xtask/tests/tooling.ps1`);
- on Linux, the packaging version checks (`xtask/tests/packaging-version.sh`), two seconds of
  `audio-bench` on the fake backend, and the native JACK and Xvfb steps described below;
- the license check (`cargo deny check licenses`);
- in `rt.yml`, for a change its path list covers, on four runners: clippy with all targets and the tests for
  `transit-rt`, `transit-mix` and `transit-playback`, and both again for `transit-rt` with `force-fallback`;
  and on Linux the `transit-rt` tests under SCHED_FIFO; and in its `follow-read` job, on five runners (Linux on ARM64 among them):
  `cargo xtask follow-read` on a release build of the program, and the follow slot's stop-point tests, which need the
  playback crate's `publish-test-hooks` feature and so run as a Cargo call of their own with a target directory of their own.

The native-backend features need no SDK. The Linux job of `.github/workflows/ci.yml` is the Linux
compile proof. It needs `libasound2-dev` and `pkg-config`, adds the native JACK clippy and tests, and
runs the plug-in editor window tests under Xvfb (`xvfb-run`). The CLAP host's editor window tests
start a private Xvfb of their own in every test run, and run nothing where Xvfb is not installed. CI runs a strided subset of the oracle
nulls; `TRANSIT_FULL_ORACLE=1` runs the full ones ([where that happens](docs/contributing/evidence/gates.md#known-enforcement-gaps)). The job lists are in
[`hardware-and-ci.md`](docs/contributing/evidence/hardware-and-ci.md#ci); details and the reasons are
in [`gates.md`](docs/contributing/evidence/gates.md).
A pull request from outside merges only on green CI; the maintainer checks that before merging, and no
repository setting does.

Tests take scratch folders from `transit_test_support::TestDir` (removed when the test ends); `cargo xtask temp-dirs` rejects a direct system temp directory call. `transit-*` folders left in the system temp directory by older runs are safe to delete.

## Picking up an issue

- An assigned issue is being worked on. Pick an unassigned one; "good first issue" and "help wanted"
  are good places to start.
- Before you start, comment on the issue or open a draft pull request with "Fixes #N" in the
  description, so nobody duplicates your work.
- If you stop, say so on the issue so someone else can take it.

## Adding a known issue or an escape record

The indexes in `docs/known-issues/README.md`, `docs/adr/README.md` and `docs/escapes/README.md` are
generated. Your pull request adds one file and nothing else: never edit or commit the table or list between
the `indexes:begin` and `indexes:end` markers. CI validates your file, and after the merge `main` regenerates
the table. You need no toolchain; the GitHub web editor works (add the file, open the pull request).

1. Name it. A known issue goes in `docs/known-issues/entries/`, an escape in `docs/escapes/`. The name is its
   id: `issue-<number>.md` for the GitHub issue it belongs to, `issue-<number>-b.md` for a second entry on
   the same issue (ids are unique across both folders, so a defect with a known issue and an escape needs the
   suffix on one), or a short lowercase kebab-case slug such as `midi-capture-ring.md` when there is no issue.
2. Write it. A known issue starts with a hidden block, then one paragraph (it may be wrapped; no blank line,
   no `|`):

   ```
   <!-- transit-index
   status: Open
   follow-up: What would fix it, or the gate that watches it.
   -->

   What is wrong, in one paragraph.
   ```

   Links to other files are written from the entry's own folder (`../../adr/0018-plugin-host-thread.md`), and
   every one must resolve. Do not add `order`, and do not copy it from an old entry such as `K42.md`: it only
   belongs to the entries converted from the old table, and the check refuses it elsewhere. An escape is the
   record format of [`escape-record.md`](docs/contributing/evidence/escape-record.md) with a `# <what escaped (#issue)>`
   heading; its list line is that heading.
3. Optional, with a toolchain: `cargo xtask indexes --validate` runs the same check CI does, and
   `cargo xtask indexes` shows you the table row it will produce (leave the README out of your commit).

Rules:

- `unsafe` only in the crates on the xtask allowlist (`cargo xtask layers` enforces it): `rt`, the native audio backends `audio-wasapi` and `audio-asio` (COM, Win32 and ASIO driver calls) and `audio-jack` (libjack calls and their callbacks), the plug-in host crates' SDK-interface code (`clap-host`, `vst3-host`, `au-host`), the libopus C API in `opus`'s `src/ffi.rs` (ADR 0048), and the dev-only C++ oracle's `src/ffi.rs` (`macro-osc-oracle`, ADR 0033). Every block carries a `// SAFETY:` comment, and the refutation review quotes each one (ADR 0013 and its amendments).
- No panics in non-test code; return errors.
- No Rust file over 1500 lines (`cargo xtask file-size`); split by concern before adding to a file near the budget. A data table (a file that only holds a lookup table, kept whole) is exempt through a reviewed row in `DATA_TABLES` in `xtask/src/file_size.rs`; the gate checks the file holds data only.
- Tests do not assert scheduling or real-clock outcomes, and a failing test is never rerun to make it pass
  ([the rule on reruns](docs/contributing/evidence/gates.md#reruns), [escapes](docs/escapes/)).
- A change under `.github/workflows/` or to the path-filter gate (`xtask/src/ci_path_filters*`, and how it is started) needs an
  independent review ([`ci-path-filters.md`](docs/contributing/evidence/ci-path-filters.md#changes-that-need-independent-review)).
- Use American English in code, comments, UI strings and docs.
- Do not add assets without a row in `ATTRIBUTION.md`.
- Crates are named `transit-*`. The settings folder is `transit` (`TRANSIT_CONFIG_DIR` overrides it).

By contributing you agree that your work is licensed under MIT OR Apache-2.0, like the project.
