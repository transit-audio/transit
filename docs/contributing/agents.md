# Working on transit with AI coding agents

transit is built largely by AI coding agents under human direction. This page describes the workflow
that has worked, so you can reproduce it with any agent or model. Nothing here is tied to a vendor.

## The shape

- **Coordinator and architect.** It briefs builders, classifies findings, decides what is in scope and
  takes decisions to the project owner. It writes no code itself.
- **Builders.** Each works in its own git worktree on its own branch, with a narrow scope.
- **An independent reviewer for every change** ([ADR 0009](../adr/0009-refutation-review-before-every-push.md)).
  A fresh agent with no context on the change tries to break it before it merges. Only a critical
  finding blocks; what "critical" means is defined once, in the
  [merge bar](evidence/refutation-review.md#merge-bar). Anything else becomes a known issue or a follow-up issue.
- **An independent judge for designs and records.** An ADR, an amendment or a design is judged by
  someone who did not write it, over rounds until settled.
- **A gate runner.** It runs the full gates on dedicated hardware and reports each result by commit.
- **A housekeeping pass after every landing.** Close issues with the commit hashes, update
  [known issues](../known-issues/README.md) and the README feature list.
- **`main` moves only by a landing.** How a branch reaches one is in [Hand-off and landing](#hand-off-and-landing).

## Model tiers by task class, not by name

- **Cheapest tier:** docs, issue housekeeping, periodic checks.
- **Mid tier:** scoped, well-briefed code tasks and merge chains.
- **Strongest tier:** engine, `unsafe`, FFI and threading work, and every refutation review of such work.
- **The coordinator itself** runs on the strongest model available, since it makes every judgment call:
  what to build, how to brief, what a review finding means, and when a result is good enough to merge.

## Briefing a worker

A good brief is the biggest token saver. Include:

- the goal, and what is already ruled out;
- file and line pointers instead of pasted code;
- the exact gate commands to run;
- scope boundaries: the files it must not touch, and the worktree it works in. A builder that hits a
  boundary stops (see [Working practices](#working-practices));
- what the report must contain: commit SHAs, test counts, a coverage table of what each new test
  proves and what its negative control printed, and every `// SAFETY:` block quoted when `unsafe` is
  involved.

## Token habits

- Run per-crate tests while iterating (`cargo test -p <crate>`) and the full workspace test before hand-off.
- Never ask for verbose builds. Grep before reading whole crates.
- One cargo job per worker, each worktree on its own target directory, and a small cap on concurrent
  heavy builds on one machine. Why: targets are large and fill the disk, and a shared target lets one
  checkout reuse another's stale artifacts.
- Start a fresh worker for each new task; long-lived workers carry stale context.
- Have workers report conclusions, not file dumps.

## Repo rules agents must know

- Commit by pathspec (`git commit -- <paths>`), never `git add -A`. No attribution or co-author lines.
- Small commits: one nameable thing each (a pure move, one behavior with its tests, one fix, one docs
  change), never squashed at landing. Why: a regression bisects to one reason.
- Public text (code, docs, commits, issues) carries no private paths and no agent or model names. Why:
  the repository is public and its history is permanent.
- `unsafe` only in the crates on the xtask allowlist (`cargo xtask layers` enforces it): `rt`, the native audio backends `audio-wasapi` and `audio-asio` (COM, Win32 and ASIO driver calls) and `audio-jack` (libjack calls and their callbacks), the plug-in host crates' SDK-interface code (`clap-host`, `vst3-host`, `au-host`), the libopus C API in `opus`'s `src/ffi.rs` (ADR 0048), and the dev-only C++ oracle's `src/ffi.rs` (`macro-osc-oracle`, ADR 0033). Every block carries a `// SAFETY:` comment, and the refutation review quotes each one ([ADR 0013](../adr/0013-unsafe-only-in-transit-rt.md) and its amendments).
- American English in code, comments, UI strings and docs.
- An escaped defect gets an escape record and a gate-class rule
  ([escape record](evidence/escape-record.md)); never patch around a defect, keep the repro.
- No Rust file over 1500 lines. `cargo xtask file-size` is a ratchet over the `OVER_BUDGET` table: a
  listed file may only shrink, an unlisted one may not cross the line. Never grow a file near the
  budget; split it by concern as a pure move first, then add the code. A data table (a file that only holds a lookup table, kept whole and named for what it holds) is exempt through a reviewed row in `DATA_TABLES` in `xtask/src/file_size.rs`, and the gate checks the file holds data only ([`evidence/gates.md`](evidence/gates.md)).
- A test that needs a scratch folder takes it from `transit_test_support::TestDir`, which removes it when the test ends; `cargo xtask temp-dirs` rejects a direct system temp directory call ([`evidence/gates.md`](evidence/gates.md)).
- Tests do not assert scheduling or real-clock outcomes (E49 class). A freshness or rate comes from the
  message's own stamp (E59), and a test that compares file times sets them itself (E60). A playback
  or UI test that renders four or more strips calls `MixEngine::force_serial(true)` unless it tests the
  workers; the render workers are the default, and `TRANSIT_RENDER_POOL=0` renders serially
  ([ADR 0029](../adr/0029-strip-job-slots.md), [gates](evidence/gates.md)).
- A failing test is never rerun to make it pass, and a chain never reruns a failed test even to
  capture its message. Read the output, report it verbatim and bug-hunt the root cause before any test
  change. A failure is real whatever the host's load (E61); a starved run records that load and does
  not wait for a quiet host. The few faults that allow a repeat, all of them faults where no test ran,
  are listed in [Reruns](evidence/gates.md#reruns), the one rule on this. A builder whose new test fails
  finds the cause and changes the code; that is a new run, not a rerun. Reproducing a failure outside
  qualification to find its cause is expected, and clears nothing. See [`../escapes/`](../escapes/)
  and the [escape record](evidence/escape-record.md).
- One cargo target directory per checkout class. Agents working in different worktrees must not share
  a target directory at the same time: cargo then reuses another checkout's stale binaries or loses
  artifacts (E0463, #159). Give each concurrent worktree its own.
- The dev and test profiles use `debug = "line-tables-only"` (workspace `Cargo.toml`, #282): panic messages and
  backtraces keep file and line, and a private target is about half the size (12.0 GiB to 5.3 GiB for the
  mix, dsp and engine test binaries), which matters with several agents sharing one disk. For a debugging
  session that needs variable-level debuginfo, run `CARGO_PROFILE_DEV_DEBUG=2 cargo test ...` in a private target.
- A default changes only on a measurement on the reference hardware. Benchmarks live in
  [`../benchmarks/`](../benchmarks/README.md); the escapes behind the rules are in [`../escapes/`](../escapes/).
- Non-blocking review notes become known issues or follow-up issues. Do not drop them silently.
- Decisions live in ADRs. The project owner accepts them. A worker may draft an ADR or a dated amendment when the brief asks for it; a draft is judged by an independent reviewer over rounds until settled and is not in force until accepted.
- Crates form layers and a crate depends only on lower ones; nothing below the UI depends on egui.
  `cargo xtask layers` enforces it.
- Never crash: no `unwrap()`, `expect()`, `panic!`, `todo!` or `unreachable!` in non-test code; treat
  file, MIDI and plug-in data as hostile; the audio callback never allocates, locks or blocks. Every
  crash fix lands with a regression test.
- Session files: new fields use `serde(default)`, never `deny_unknown_fields`. The guarantee that old sessions load begins at beta. While transit is alpha, avoid gratuitous incompatibility and document an intentional break. This does not authorize silent corruption or destruction of existing session data ([session format](knowledge/session-format.md#rules)). In alpha no migration shims are written; a compatibility reader exists only where a record says so and is removed when that record says.
- A test is evidence only if it fails without the fix ([below](#a-test-is-evidence-only-if-it-failed-first)).
- Never edit an expected value to make a test pass without stating why the new value is right. A test
  whose expected coordinates or strings no longer match is a finding: find what moved and why first.
- Every bundled asset needs a row in `ATTRIBUTION.md`.

## The three rules agents break most often

### Gates print success before the commit

A commit follows a gate's printed success, never the other way. Do not chain a commit after a command
that only prints (a pipe into `tail`, an `echo`, anything that discards the gate's exit status): the
commit runs whatever the gate said. Run the gate, read its pass line, then commit. Why: a commit with a
failing lint or a failing build is a bisect hazard, because history is bisected commit by commit.

### A test is evidence only if it failed first

A new test fails by assertion before the fix (not by a compile error or a panic elsewhere), and then
passes with it. A negative control proves the test bites: remove the fix, or apply one mutation per
build, and the test must fail again for the right reason. A control that needs the old code runs from
a `git archive` copy in a fresh target directory, because a warm target reuses the head's artifacts and
passes falsely. Report what each control printed. A control that still passes proves nothing: say so
and fix the control. Why: a test that passes with the fix removed guards nothing.

### Run CI's exact commands

Run the command CI runs, with the same flags and scope, not a narrower local form:
`cargo clippy --locked --workspace --all-targets -- -D warnings`, not a per-crate `-p <crate>` lint.
Why: a per-crate lint passed locally and failed on all three CI platforms. The commands are in
[CONTRIBUTING.md](../../CONTRIBUTING.md#gate-commands).

## Evidence

- **Hardware evidence.** Exploratory captures inform a design and are labeled as such; they never stand
  in for qualification. A result "verified against a fake" is unverified for a claim about a device.
  Why: a fake encodes what the author expected the device to do.
- **An independent instrument.** For a property that keeps producing defects one at a time, build an
  oracle that shares no code with the thing it checks, prove by mutation that it rejects a wrong
  implementation, and measure before redesigning. Why: a checker that shares code with the subject
  repeats its mistakes, and a redesign without a measurement guesses.
- **A builder's coverage table is a claim.** The reviewer reads it after the diff and matches it row by
  row against the tests and their controls. The builder's explanation of the change is not part of it and
  is [held back](evidence/refutation-review.md#what-the-reviewer-gets). Why: a table nobody checks only records what the builder believes.

## Design and review

- **Design before build for architectural repairs.** The design is written to be attacked, is judged by
  someone who did not write it, and states which properties hold by construction and which by a bounded
  check. Why: a repair built on an unexamined design repeats the defect in a new place.
- **Findings on a design are classified.** Safety (asserting something there is no evidence for) and proportion (a
  recovery more disruptive than the fault) block. Completeness alone (not reconstructing information the
  source did not deliver) is documented as a known limitation and does not block. Why: a recovery that
  invents data or disrupts more than the fault does harm, while a documented gap does not. Findings on a
  change are measured against the [merge bar](evidence/refutation-review.md#merge-bar) instead.

## Working practices

- **Stop and hand back at a boundary.** When a boundary in the brief is hit or a tool permission is
  refused, stop and hand back; never work around it, and report the exact text. Why: the boundary was
  set for a reason the worker may not see.
- **A known correctness defect is never accepted as a cost by a worker.** It goes to the project owner.
  Why: whether a defect is worth its benefit is the owner's call.
- **Related defects become task lines; landing and closing are separate decisions.** A defect in the same
  code path or with the same cause, found during a fix, is added to that issue as a task line and governs
  when the issue closes. It blocks the landing only when it independently meets the
  [merge bar](evidence/refutation-review.md#merge-bar). Fix it in the same branch when it is small.
  Why: a separate issue lets the parent close with the defect still live, and a landing held for a defect
  that does not block keeps a finished fix from its users.
- **Hand back before the context is two-thirds used,** at a commit boundary, with the exact state
  (head, what ran, what is owed). Why: a worker that runs out mid-step leaves work nobody can verify.

## Gates

The local gate is the [gate commands in CONTRIBUTING.md](../../CONTRIBUTING.md#gate-commands), the only
place they are listed. `.github/workflows/ci.yml` runs most of them over Windows, Linux and macOS jobs
([the job lists](evidence/hardware-and-ci.md#ci)); the list says which ones it does not run, and what CI
runs besides. Area gates are in
[`evidence/gates.md`](evidence/gates.md).

## Hand-off and landing

- A full local workspace test at the exact head precedes every hand-off for review. Filtered,
  crate-scoped tests are for the inner loop only. Why: a change in one crate breaks tests far from it.
- Public CI (Windows, Linux, macOS) is the hand-off bar for a component branch. Push the branch as
  `gate/<name>` and start the workflow on it: `gh workflow run ci.yml --ref gate/<name>`. A push to a
  gate branch does not start it, because the workflow runs on its own only for pull requests and
  pushes to `main`; other branches need `workflow_dispatch`. (The one workflow a gate branch starts by itself
  is `arm64-fences.yml`, on a branch named `gate/arm64-fences*`.) Read the result, then delete the gate branch.
- What follows about gates before a push is for code landings; a documentation-only landing has
  [its own rule](evidence/hardware-and-ci.md#documentation-only-landings).
- Integration and final qualification of a landing stack run the full gates on dedicated hardware, on the
  combined tree. Why: individual branches pass on their own and can still break each other.
- A code landing also waits for green public CI on a gate branch at the exact commit it will push. Why: only public
  CI covers macOS and the tests that the local gate leaves out ([hardware and CI](evidence/hardware-and-ci.md#ci)).
- Hand-offs, landings and releases leave a [qualification record](evidence/gates.md#qualification-record): the
  exact commit, the configuration, and a line for each requirement that no command checks.
- The record of a landing names the independent review of each change and its verdict. No repository
  setting or gate checks that a review took place. The maintainers' own landings do not go through a pull
  request; a contributor's change is merged on GitHub from one. Why: a skipped review would otherwise leave
  no trace.
- `main` moves only by a landing. A red `main` stops every landing until it is explained and fixed, and a
  release tag and an external pull request merge need green CI. After a landing's push,
  the runs on `main` are watched, not waited for.

## A worked example

The plug-in host thread ([ADR 0018](../adr/0018-plugin-host-thread.md), issue #36). The coordinator
briefed a strong-tier worker to write the ADR first, then implement on a branch. A fresh reviewer,
given only the diff and the authority documents, found one blocking finding: a "not responding" mark
that never cleared, which left stale plug-in state on save. The worker fixed it, and the reviewer
re-verified with its own probe. At the merge gate, three tests turned out to assume synchronous
plug-in loading; they were fixed and the branch merged. The housekeeping pass closed #36 with the
commit hashes and filed the non-blocking follow-ups as #56.

## If you only have a chat window

The same shape works with a single agent playing the roles in sequence: brief, implement, gate,
review, housekeeping. Start the review in a fresh conversation, give it the diff but not your
reasoning, and ask for counterexamples. The non-negotiable part is the refutation pass before a PR.
