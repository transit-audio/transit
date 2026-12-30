# Hardware evidence and CI

## CI

`.github/workflows/ci.yml` runs on every pull request and on every push to `main` (except changes
only to the files listed in [`ci-path-filters.md`](ci-path-filters.md)), on demand through `workflow_dispatch`, and cancels a superseded run.
A component branch is qualified on it before hand-off: push the branch as `gate/<name>` and start the
workflow on it, because a push to a gate branch does not start it (only `gate/arm64-fences*` starts a
workflow by itself, `arm64-fences.yml`).

**A code landing waits for CI on a gate branch.** Every landing is a code landing unless it is
[documentation-only](#documentation-only-landings). The exact commit to be landed is pushed as `gate/<name>`, and
the push to `main` follows only when `ci.yml` is green there, and `rt.yml` too when the stack changes a path
in its list. The stack also passes the full gates on dedicated hardware (Windows and Linux). Both are needed,
because each covers what the other leaves out:

- no local gate runs macOS;
- the local Windows gate leaves out the tests that open the real audio devices of the machine it runs on: three
  device tests, the app's library tests and its `report_cli` tests. The public `windows` job runs them;
- on 2026-12-12 a stack passed both local gates, and a render worker test then hung on the public Linux runner,
  with the stack already on `main`.

After the push the runs on `main` are watched, not waited for. A red `main` stops every landing until it is
fixed, and a release tag and an external pull request merge need green CI.

No status check is required on `main` by repository settings: the maintainer and the landing chain hold to
these results ([who enforces the gates](gates.md#who-enforces-the-gates-on-main)).

**The same commit runs again on `main` after a code landing,** and that is kept on purpose. It is a second sample of
behavior that depends on scheduling: on 2026-12-19 a commit that had passed macOS on its gate branch failed it
on `main`. The push also starts the workflows that select by path (the index tables, the website), which a gate
branch does not start. A job on `main` that GitHub canceled with zero steps run, for lack of a runner, does not
make `main` red when the identical commit has already passed the same job; the
[rule on reruns](gates.md#reruns) says how often it may be repeated, and when the same holds for a commit that
changes only Markdown.

**Follow-up pushes wait for the landing commit's CI and Realtime runs to finish.** A newer push to
`main` that starts either workflow cancels its run in progress (one run per ref), so the landed commit
would be left without its own verdict. For CI this includes documentation pushes that it does not
skip, such as the user guide or the README; a push of release notes or news entries alone starts
neither.

Jobs:

- `windows` (native WASAPI and native ASIO in every Windows build; no feature, ADR 0046): the tooling
  script checks (`xtask/tests/tooling.ps1`), `cargo xtask feature-leaks`, `cargo xtask layers` (which includes the file-size
  ratchet), `assets`, `timing`, `help` and `indexes --validate`, a library check of the CLAP and VST3
  hosts, the workspace clippy (`--all-targets`, `-D warnings`), the library-only clippy of
  `transit-mix`, `transit-plugin-host`, `transit-dsp`, `transit-rt` and `transit-playback` (#215), and the workspace tests.
- `linux`: the packaging version checks (`xtask/tests/packaging-version.sh`), `cargo fmt --check`,
  `cargo xtask timing`, the device-free `audio-bench` run (the fake backend for two seconds), the
  bare-metal check of each enrolled crate (ADR 0037 Tier B; the step "Bare-metal library check" is the
  list), the host library check, both clippy runs as on Windows, the native JACK clippy and
  tests, the workspace tests (the UI tests on Mesa's CPU Vulkan driver), and the plug-in editor window
  tests under Xvfb. It is the Linux compile proof.
- `macos`: a check that the runner is ARM, the host library check, the workspace clippy and the workspace tests (`crates/au-host`
  and the objc2 code compile only there).
- `deny (licenses)`: `cargo deny check licenses` against `deny.toml` (#736). A finding fails the
  run.

### Documentation-only landings

A documentation-only landing goes straight to `main`, without the gate branch and without the code gates. It
has its own checks (the index and link checks, and a look at the built page when the website changes) and its
review, and `main`'s own runs then cover it: `ci.yml` unless it skips every changed file, `indexes.yml` and
`pages.yml` by their paths.

A landing is documentation-only when every changed file is under `site/` or `docs/` or is a Markdown file, and
none of them is an image or another binary asset, or an input of a build or a test. These are such inputs, so a
change to one is a code landing: `README.md`, `ATTRIBUTION.md`, `docs/help/*.toml`, `docs/troubleshooting.md`,
`docs/building.md`, `docs/releasing.md`, `docs/shortcuts.md`, `docs/design/language/tokens.json` and
`xtask/tests/fixtures/indexes/`. Who reads each one is in [what CI may skip](ci-path-filters.md#runs-ci-read-by-something).
A landing that mixes documentation with anything else is a code landing.

For a [release](../../releasing.md), both kinds occur. The release commit changes `Cargo.toml` and `README.md`, so
it is a code landing and waits for its gate branch; the wait for green CI in step 1 there is the one that comes
after it, on `main`, before the tag. The news entry that is added after a landing or a release changes only
`docs/news.toml`, so it is documentation-only.

### Rust toolchain

Every CI job and every release job installs Rust 1.99.1, not "stable". Each workflow sets it once in
`RUST_TOOLCHAIN` under its top-level `env:`, and the install steps and the `cargo-deny` jobs read that
value. The install step prints `rustc --version` and `cargo --version` (and `cargo clippy --version`
where clippy is installed), so a CI log shows the version that ran.

Run the local gates on the same version. Check it with `rustc --version`. A different version can pass
locally and fail in CI, or the reverse, because lints change between releases.

A toolchain upgrade is a deliberate change of its own, on its own branch, and it is qualified on its
own. It passes the full gates on all three CI platforms and the full local workspace test on the new
version. Any new lints are fixed in that same change. It is never a side effect of another change.
Raising `RUST_TOOLCHAIN` in every workflow file is the whole edit.

`.github/workflows/advisories.yml` runs the RustSec advisory check weekly and on demand. It is a
report, never a gate: a new advisory changes its result with no change in the repository.

`.github/workflows/indexes.yml` carries the generated-index checks (ADR 0050): every pull request,
including one that touches only an entry file, runs `cargo xtask indexes --validate`, and a push to
`main` that touches a path in the workflow's `paths` list (the entry folders, `xtask/` and what entries
can link to unseen by CI) regenerates the three tables, commits them back when they changed and runs
`--check`. Both jobs also run `cargo xtask ci-filters`, the gate that guards the path filters
([`ci-path-filters.md`](ci-path-filters.md#the-gate-that-guards-the-filters)).

`rt.yml` (the realtime-crate platform matrix) runs on pushes and pull requests that touch anything its
jobs build or read (`transit-rt`, `transit-mix`, `transit-playback`, their path dependencies, `xtask` and the build
settings; see [`ci-path-filters.md`](ci-path-filters.md)), and on tags. `release.yml` runs only on release tags and
manual dispatch. The gate does not call `cargo xtask ci` as a whole: `rt-targets` is covered by
`rt.yml`, and its device-free bench step (`audio-bench-fake`) runs in the `linux` job. In every workflow each Cargo call that resolves
dependencies uses `--locked`, the xtask gates included (`cargo --locked xtask <gate>`), so a stale `Cargo.lock`
(which also pins the patched cpal revision) fails the first of them. `cargo fmt` resolves nothing and has no
`--locked`. Without the flag the first call would repair the file and hide it from the later ones.

Not gated: FreeBSD, dependency advisories (the weekly report above), and every hardware test. Hardware tests are `#[ignore]`d and never CI
gates: they need a real device and a person (see below). All ignored tests are listed by group, with an
owner for each, in [gates](gates.md#ignored-tests).

The Windows release job builds one target, `windows-x86_64` (native WASAPI and native ASIO are in
every Windows build, no SDK); the `windows` job in `ci.yml` builds and tests the same configuration.

## Hardware evidence

### Running the hardware tests

From a clone, on the machine with the interface (Windows, 64-bit):

```
cargo test --release -p transit-playback -- --ignored hardware_ --nocapture
```

`--test-threads=1` is no longer required (every hardware test holds one process-wide lock) but is
still fine. The loopback tests play a click out of one output and listen on one input; the pair is
`out:in` with 1-based channel numbers, read from the environment:

- `TRANSIT_LOOPBACK_SCARLETT` (default `2:2`): Focusrite USB ASIO, output 2 cabled to input 2.
- `TRANSIT_LOOPBACK_MODEL12` (default `1-2:1`): Model 12, the click on USB OUT 1 and OUT 2 together
  (the stereo path `1-2`, as the Audio Devices window sends it), MAIN L cabled to input 1. Mixer
  channel 2 is in PC mode, so OUT 2 reaches the main bus.

Either side takes one channel (`2`) or an ascending range (`1-2`). The tests run the same loop
measurement as Audio Devices > Calibration > Measure (`Player::start_loop_calibration`, by sample
position), not a separate probe, so they cannot disagree with the app.

Set them when the cable sits elsewhere, for example `TRANSIT_LOOPBACK_MODEL12=3-4:2`. Each loopback
test prints the measured round trip, the driver-reported output plus input latency and their
difference; it passes when the measurement is at least the driver figure minus one buffer and at most the driver figure plus eight
buffers. The interface's output level must be up (monitor knob and the output's fader) for the click
to return; a silent loop reads as "no click found", not as a failure of the device.

Needed when the claim is about real devices: latency, clock behavior, driver quirks, MIDI timing,
plug-in editors. A report includes:

- OS version, audio backend (WASAPI, ASIO, CoreAudio, ALSA or JACK), device and driver, sample rate,
  buffer size.
- The build identifier (version and commit) that was tested.
- The steps, the observed numbers (frames, milliseconds, xrun counts), and the app log from the
  settings folder (see `../../building.md`).
- A control: the same steps with the change reverted, when feasible.

Backend clock numbers carry unknown offset uncertainty; do not present them as certified latency
(see `../knowledge/clocks.md`). Fake-device results prove logic, not hardware.

Drivers can report a few frames more than the measured loop (Scarlett at 64: 326 measured against
328 reported; Model 12 at 256: 987 against 995), so the loopback tests accept a round trip down to
the driver figure minus one buffer.

### Render worker runs (#124 gate 6)

The gate 6 runs compared serial (then the default) with the render workers (`TRANSIT_RENDER_POOL=1`,
then opt-in) through the device
([2026-10-28 benchmark](../../benchmarks/2026-10-28-scarlett-render-workers-gate-6.md)). With them
and the #130 eight-hour run, the workers became the default on 2026-10-29; `TRANSIT_RENDER_POOL=0`
now renders serially, and a serial-against-workers run sets it for the serial half. The
strips' deadline as a share of the period defaults to 150 for device periods of 1.5 ms and below
(64 frames at 48 kHz) and 100 above (#172, from those runs' share section); `TRANSIT_STRIP_DEADLINE_PERCENT` (25 to 300) overrides it at
every buffer size to measure another share. The diagnostics report prints the share each run used
and where it came from (`Strip deadline: 150% of the period (default for 64 frames at 48 kHz)`, or
`(TRANSIT_STRIP_DEADLINE_PERCENT)`), and the device-free bench (`crates/mix/tests/render_headroom.rs`)
takes the same variable and prints the effective share per row.
