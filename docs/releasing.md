# Releasing transit

Releases are tag-driven. `.github/workflows/release.yml` does the building.

1. Bump `[workspace.package] version` in the root `Cargo.toml` (for example `0.3.0`; the app and
   every crate inherit it) and refresh `Cargo.lock` with `cargo metadata`. Update the README's two current-release sentences (the intro note and the Downloads paragraph: the tag link and the asset names) in the same commit. Write the release notes in
   `docs/releases/vX.Y.Z.md` with a `## Highlights` section first (see `docs/releases/README.md`). Commit both and land
   that commit as a code landing ([hardware and CI](contributing/evidence/hardware-and-ci.md#documentation-only-landings)):
   it waits for CI on a gate branch before the push. Then wait for CI on `main` to be green before the tag, and
   push nothing else to `main` until its CI and Realtime runs have ended: a later push cancels them. A commit that changes only files `ci.yml` skips, such as the release
   notes, has no CI run of its own: when the commit to be tagged is one, read the result of the last commit before
   it that has a run ([what CI may skip](contributing/evidence/ci-path-filters.md)).
2. Refresh the screenshots (`docs/images` and `site/static/assets`) at every release that changes the UI. Take them
   from the release build through the control channel, using the built-in demo session
   (`--demo --no-audio --control 0`) on a scratch config directory, never a user's real config. Five shots:
   arrange, mixer, piano roll, MIDI mappings, and Audio Devices with fake devices.

3. Add this release's corpus files, `crates/model/tests/corpus/v<version>-demo.transit` and `v<version>-features.transit`,
   from the release commit (before tagging, so the files are what the tag writes):
   `cargo test -p transit-engine --test corpus_generate -- --ignored --nocapture write_corpus_files` (the name keeps the other generators, which write the rack and take fixtures, from writing files for this release). Extend the features session
   in `crates/engine/tests/corpus_generate.rs` first if the release serializes something new, then run
   `cargo test -p transit-model` and commit the two files (`crates/model/tests/corpus/README.md`). Never
   regenerate an earlier release's files. A new release's two files also need their two rows in `INCOMPLETE` in `crates/mix/tests/sched_equivalence.rs` (copy the previous release's rows; the test prints the computed sets if they differ).

4. Housekeeping, before the tag:
   - Re-read `AGENTS.md` and everything it points to (`CLAUDE.md`, `docs/contributing/agents.md`,
     `CONTRIBUTING.md`, the evidence docs) against the rules in force, and fix stale statements.
   - Refresh the "What each record decided" table in `docs/benchmarks/README.md` with any record or
     decision since the last release.
   - Refresh the escapes index (`docs/escapes/README.md`) and the escape count quoted in the README's
     "How we decide" section.
   - Confirm the known-issues table matches the Known issues in the release notes.
   - Add the release to the news on the website (below), after the release is published.

5. Tag that commit `vX.Y.Z` or `vX.Y.Z-pre` (for example `v0.2.0-alpha.1`) and push the tag:

   ```sh
   git tag v0.2.0-alpha.1
   git push origin v0.2.0-alpha.1
   ```

6. `release.yml` builds the archives and attaches them to the GitHub release for the tag, once everything in
   [what a release needs before it publishes](#what-a-release-needs-before-it-publishes) has passed. A tag with a suffix (for example `v0.8.0-rc.1`) is published as a GitHub pre-release; a plain tag is a normal release, so GitHub shows the newest one as "Latest". While transit is alpha the workflow puts a fixed "Alpha software" block at the top of the body:
   - Windows x86_64 (one download, a `.msi` installer and a portable `.zip`): `windows-x86_64`
     (native WASAPI and native ASIO; see below). Signed with Azure
     Artifact Signing (see below). SmartScreen may still ask for "More info", then "Run anyway".
   - macOS arm64: `transit-v<version>-macos-arm64.dmg` (`transit.app` with a drag-to-Applications
     window, built by `packaging/macos/package.sh` in the `macos-dmg` job, with the app icon compiled
     on macOS 26 by the `app-icon` job; a failed icon job skips the DMG and the publish job) and a
     `macos-arm64` tarball with the bare binary and `audio-bench`. Ad-hoc signed and not notarized unless the signing secrets below are set.
     If macOS blocks the app, run `xattr -dr com.apple.quarantine /Applications/transit.app` or
     right-click it and choose Open.
   - Linux x86_64: tarball, AppImage, deb and rpm, built with the native JACK backend (`native-jack`;
     libjack is loaded at run time, so the binaries start without JACK installed).
7. The release body comes from the repository: when `docs/releases/<tag>.md` exists at the tag, the
   publish job uses it as the whole body. Without that file the body is the generic download text plus
   GitHub's generated notes. Check the release page when the archives look right. The body can still be
   replaced after publication with `gh release edit <tag> --notes-file <file>`.
8. `release.yml` then announces the release on Discord (the "Announce on Discord" step, which runs after
   the release is published). It posts as "transit releaser" and reads the published release body back, posting the top-level bullets of its `## Highlights` section (up to
   1800 characters; the first paragraph when there is no Highlights section) with a link to the
   release, and stops at the checksums section. Put the Highlights first when you write the notes.
   The step uses the `DISCORD_WEBHOOK_URL` repository secret; with the secret missing it logs and
   skips, and a Discord failure never fails the release (`continue-on-error`). To test the webhook
   without a release, run the workflow by hand with `discord_test` set; only the test post runs.
   A minor release (`vX.Y.0`) pings @everyone; a patch release (`vX.Y.Z`, Z above 0) never does, and the test run never does. Discord has no webhook permission for mentions, so `allowed_mentions` in the payload is the only control: patch releases and the test job set `parse: []` explicitly, and a stray "@everyone" in the release notes cannot ping.

## What a release needs before it publishes

The `publish` job of `release.yml` runs only for a pushed tag, and only after these jobs of the same run have
passed. A manual run of the workflow never publishes and never runs the evidence job. The full oracle
comparison runs in a manual run started on a tag, not in a manual run from a branch.

- **The builds**: every platform and the macOS DMG.
- **`qualify`**, on Linux: the [release-only sweeps](contributing/evidence/gates.md#release-only-sweeps), and with
  `TRANSIT_FULL_ORACLE=1` every sweep point of the ported instruments against their references. CI compares every
  tenth.
- **`evidence`**: `ci.yml` and `rt.yml` are green on the tagged commit. It runs after the jobs above, so that a run
  which fails while they work is seen, and it reports even when one of them failed.

What the evidence job counts:

- Every push run and every manual run of the two workflows on the exact commit, and every attempt of each. It waits
  for runs in progress (the tag starts a Realtime run of its own), up to 170 minutes, and reads both workflows a
  second time before it passes. Pull request runs do not count: they test a merge.
- **A failure blocks the release for good,** a failed setup step included, whatever a later run or attempt says. The
  way out is a new commit and a new tag.
- A commit without a CI run, because it changes only files `ci.yml` skips, is judged by the nearest earlier commit
  that has one.
- A job that GitHub canceled with zero steps run, for lack of a runner, is excused by another green run or attempt of
  the same workflow on the identical commit. Without one, repeat that job as the
  [rule on reruns](contributing/evidence/gates.md#reruns) allows, then rerun the failed jobs of the release. The rule
  there for a commit that changes only Markdown does not apply to a release.
- A run that a later push canceled is excused by another run of the same workflow on the identical commit that is
  green in every job. Nothing in the canceled run may have failed before that, a test in the log of an unfinished
  step included. The complete run on the gate branch counts, and for Realtime the tag's own run does. Without a
  complete CI run, start `ci.yml` by hand on the tag, and when it is green rerun the failed jobs of the release. Do
  not start `rt.yml` on the tag while the tag's own run is in progress: that cancels it, and a cancellation by a
  manual run is not excused.
- Any other cancellation blocks like a failure: by hand, by a time limit, or by the rerun of an older run.

## Latest news on the website

The Latest page (https://transit-audio.com/latest/), its Atom feed (`/latest/atom.xml`) and the three newest
entries on the home page are built from one data file, `docs/news.toml`. Nothing is pulled from
anywhere else: the page shows what the file says, newest first, and the same text goes to the Discord dev
channel, so the two cannot differ.

An entry is one `[[entries]]` table appended at the end of the file (the header of the file explains each field):

- A **landing** is a change that reached the main branch, announced as "New on main". Its `date` is the UTC
  time it landed, `bullets` are the lines of the announcement exactly as posted, and `url` is the GitHub
  compare link. Append the entry in a docs-only commit once CI on the landed commit is green, push it
  (the website build and the index check run on it, CI does not, see
  [what CI may skip](contributing/evidence/ci-path-filters.md)), and post to the dev channel from the
  entry's text.
- A **release** is added after the release is published: `id = "release-vX.Y.Z"`, `kind = "release"`,
  `date` the published time, `title`, `version` (the tag), `url` (the GitHub release page), and `bullets`
  the highlights of the release notes, taken as written.

Public text only: no private paths, names of people other than credited contributors, or hardware and
plug-in product names beyond what the release notes already say. The build fails on a missing field, a
repeated `id` or an unknown `kind`, so a bad entry never reaches the site. Preview with
`hugo server --source site` (`site/README.md`).

## Released

- `v0.8.1`, 2026-12-31, commit `b62247a4` (the tag commit; the `Release v0.8.1` commit is `107fe49f`): patch: a hardware synth gets the program, bank, pitch bend and controllers it missed when its track is unmuted, a Mute on a group or VCA silences every track it controls in the mix and on external hardware, a recording whose start cannot be placed goes on until Stop and is kept, a recording made while following an external clock ends where the device stops or restarts and is kept up to there, a plug-in that puts out invalid audio is silenced and named, and the Multiband Dynamics panel has working meters and all its controls; Changed: a track inside a muted group that sounded in v0.8.0 can be silent, cycle recording while following an external clock is refused, on Linux an input that may carry the computer's own playback is monitored only when switched on, and on Windows System Audio from the output the session plays to is recorded but not monitored. Not run by hand on a Linux desktop before release. Body from `docs/releases/v0.8.1.md`.
- `v0.8.0`, 2026-12-20, commit `bfe05d5f` (the tag commit; the `Release v0.8.0` commit is `81006c22`): feature release, the sync and recording release: MIDI Clock, Transport and Song Position sent to hardware and an external clock followed, recordings placed where they were heard under plug-in latency with the click and count-in on the compensated timeline, controller chase for hardware synths, recording loss notices, sample-accurate volume automation, the first step of the audio editor, the editable MIDI Mappings window, extra instrument outputs, a pitch bend lane and locked clips; Breaking: clip group files and track presets saved before v0.7.0 are refused, and a controller on a note's own tick applies before the note. Body from `docs/releases/v0.8.0.md`.
- `v0.7.6`, 2026-12-01, commit `ee3c76dd` (the tag commit; the `Release v0.7.6` commit is `a687d296`): patch: opening a .dawproject brings in its audio clips, DAWproject stems are written at their real channel count (a mono track no longer loses 3 dB), the built-in instruments' notes and sustain pedal follow one ownership rule shared with hosted VST3 and CLAP instruments, monitoring switches fade, plug-ins are probed in a background pass after the list is in; fixes for stale note-offs and pedal values on hosted instruments, the freeze redo, MIDI Learn, track name trimming and JACK under PipeWire; url and zip updated for two advisories. JACK under PipeWire not yet confirmed on a PipeWire desktop at release. Body from `docs/releases/v0.7.6.md`.
- `v0.7.5`, 2026-11-26, commit `7e2dd8f4` (the tag commit; the `Release v0.7.5` commit is `88938fb8`): patch: Split to Mono Tracks (contributed), modal dialogs hold the app, a Scale menu for plug-in editors on Windows, hardware insert and External Instrument latency aligned at a converted device rate, the new Bounce in Place dialog, an armed track's meter shows its input unmonitored; fixes for the graphics fallback, mono strip meters, MIDI inputs across an audio reopen and the JACK under PipeWire reopen loop. Shipped with five hands-on checks outstanding, named in the notes. Body from `docs/releases/v0.7.5.md`.
- `v0.7.4`, 2026-11-21, commit `48f01670` (the tag commit; the `Release v0.7.4` commit is `efe7492b`): patch: built-in instruments start with headroom (Sampler Output level, synths at -12 dB), input paths belong to the input device that opened, Audio > Monitor Armed Tracks, converted-rate Play and Record starts no longer cut sounding audio, File > Export Audio…; Linux/JACK: patchbay links survive a reopen, Show virtual devices, rate and buffer size read from the running graph under PipeWire (not yet run on a real PipeWire machine at release). Body from `docs/releases/v0.7.4.md`.
- `v0.7.2`, 2026-11-14, commit `f274795f` (the tag commit; the `Release v0.7.2` commit is `102d513c`): patch: cycle recording makes one audio take per lap and keeps every lap, presets picked in a hosted plug-in's own editor no longer show as modified, long takes and recovered sessions save into their own folder, the macOS signature allows plug-ins signed by their vendors (not yet confirmed on a Mac), consolidated stems and MIDI export, `--null-audio`; the first release whose files carry a build provenance attestation. Body from `docs/releases/v0.7.2.md`.
- `v0.7.3`, 2026-11-16, commit `7976cd6a` (the tag commit; the `Release v0.7.3` commit is `522abf1e`): patch: count-in pickups are kept from the start of the session in a pre-count zone before bar 1, band-limited conversion between the session and the device rate with live input on time, a band-limited reader for stretched clips, hosted plug-in state protected by the unsaved mark and Undo, recording says when and where a take lost input, ASIO teardown and reopen fixes; the first release whose macOS build is signed with a Developer ID and notarized. Body from `docs/releases/v0.7.3.md`.
- `v0.7.1`, 2026-11-13, commit `5b2102a3` (the corpus commit; the `Release v0.7.1` commit is `82a95859`; the tag points at `5b2102a3`): patch: 32-bit float files keep levels above 0 dBFS, levels from automation lanes, MIDI Learn and send drags follow the channel fader's law, a re-struck key plays on, Resonator chords keep their pitches, hosted automation lanes reach the plug-in, track presets and templates carry Sampler samples. Body from `docs/releases/v0.7.1.md`.
- `v0.7.0`, 2026-11-12, commit `9baab92f` (the `Release v0.7.0` commit; tag commit `d1818bde`): feature release, the Sampler release: one kit with Pads, Slices and Instrument views, kit presets, the new device design, native Windows audio only. Body from `docs/releases/v0.7.0.md`.
- `v0.6.2`, 2026-11-04, commit `e429b777` (the `Release v0.6.2` commit; tag commit `e429b777`): patch: Linux plug-in editors that rely on the host to map their window appear (XEmbed embedder support) and an editor surface diagnostic (#289). Body from `docs/releases/v0.6.2.md`.
- `v0.6.1`, 2026-11-02, commit `a5d01bf6` (the `Release v0.6.1` commit; tag commit `a5d01bf6`): hotfix: a VST3 editor whose view reports its size only after it is attached opens again (#295). Body from `docs/releases/v0.6.1.md`.
- `v0.6.0`, 2026-11-02, commit `df7f43dc` (the `Release v0.6.0` commit; tag commit `929fb5f0`): feature release, the instruments release: racks and a MIDI effect slot, the Resonator, Modal Voice and Texture Synth instruments, the Texture, Time Stretcher, Cross Modulator and Tuner inserts, the Random Sequencer, the Filter insert with note envelopes, the Macro Oscillator shaper and matrix, take lanes, System Audio input, the render-graph tail opt-in; Breaking: twelve inherited effects and the Subtractive Synth removed. Body from `docs/releases/v0.6.0.md`.
- `v0.5.1`, 2026-10-30, commit `f26a8c88`: point release for Linux (native JACK connects under PipeWire without pw-jack, Audio Devices shows buffer, period and quantum, the buffer picker follows the server). Body from `docs/releases/v0.5.1.md`.
- `v0.5.0`, 2026-10-30, commit `f1263acc`: feature release (marquee selection and drag preview, clip tools, Logic-style fades, browser preview, Touch mode, the Info panel, editor windows that follow the main window, Linux plug-in editors, disk-backed long takes, the Macro Oscillator built-in instrument). Body from `docs/releases/v0.5.0.md`.
- `v0.4.1`, 2026-10-30, commit `4832235a`: point release (keyed plans on the workers by default, stuck plug-in Give up, title bars, status timeout, browser Locations, multi-clip copy, long takes refused loudly). Body from `docs/releases/v0.4.1.md`.
- `v0.4.0`, 2026-10-29, commit `ef9ad4e5`: engine release (parallel render pool on by default, #172, #117, #171, video removed). Body from `docs/releases/v0.4.0.md`.
- `v0.3.2`, 2026-10-27, commit `caca6f0e`: patch release (FX channel send, step idle polling, Linux diagnostics report, MIDI Mappings alignment, timing lint). Body from `docs/releases/v0.3.2.md`.
- `v0.3.1`, 2026-10-26, commit `c9c73d23`: patch release (interface zoom, step input, looped clips in the piano roll, Cycle from the selection, MIDI Mappings table, diagnostics report); screenshots refreshed.
- `v0.3.0`, 2026-10-26, commit `8d0925a7`: first release with the Linux packages (AppImage, deb, rpm) carrying the
  native JACK backend, and the Windows MSI with its installer dialogs. Body from `docs/releases/v0.3.0.md`.
- `v0.2.0-alpha.1`, 2026-10-22, commit `995cf66`. The cpal ASIO zip and MSI were removed from this
  release by hand; the workflow no longer builds them (commits `451bb52`, `f792a0e`, `f751a17`). Its DMG is
  named `transit-0.2.0-alpha.1-macos-aarch64.dmg`; later tags use the `transit-v<version>-macos-arm64.dmg` form.

## Build provenance attestation

The publish job attests every file it uploads to the release (`actions/attest-build-provenance`):
GitHub stores a signed statement that the file was built by `release.yml` in this repository from
the tag's commit. The signing identity is issued to the workflow run; no key is stored in the
repository or its secrets. To check a download:

```
gh attestation verify transit-v<version>-<platform>.<ext> --repo transit-audio/transit
```

That checks the file was built in this repository. To also require the release workflow as the
builder, add `--signer-workflow transit-audio/transit/.github/workflows/release.yml`.

The attestation says where and from which commit a file was built. It is not a code signature:
it does not change what Windows or macOS show when the file is opened (see the signing sections
below). The step does not stop a release when it fails; after publishing, check the "Attest build
provenance" step of the run, and say in the release notes that downloads can be verified only when
it succeeded.

## macOS signing and notarization (optional)

With all five repository secrets set, the macOS job imports the certificate into a temporary
keychain, signs `transit.app` and the DMG (hardened runtime, `packaging/macos/entitlements.plist`),
submits them with `notarytool --wait` and staples the tickets. With any of them missing the step logs
that it is skipping and the DMG is ad-hoc signed. Both ways the app is signed with the hardened
runtime and the same entitlements, each with its reason in the plist:
`com.apple.security.device.audio-input` (recording) and
`com.apple.security.cs.disable-library-validation` (hosting third-party VST3, CLAP and Audio Unit
plug-ins, which are signed by their own vendors; without it the hardened runtime refuses to load
them and a scan finds none, #659). After signing, `package.sh` reads the signed app's entitlements
back (`codesign -d --entitlements`) and fails if any key the plist names is missing or has another
value; it checks the app as built and the copy taken out of the finished DMG, ad-hoc or not.
The owner provides:

- `MACOS_CERTIFICATE_P12`: a Developer ID Application certificate exported with its private key
  as a `.p12`, base64-encoded (`base64 -i certificate.p12 | pbcopy`).
- `MACOS_CERTIFICATE_PASSWORD`: the password chosen when exporting the `.p12`.
- `APPLE_ID`: the Apple ID of the developer account.
- `APPLE_TEAM_ID`: the 10-character team ID.
- `APPLE_APP_PASSWORD`: an app-specific password for that Apple ID (appleid.apple.com).

When the build was notarized, say so in the release notes; they say the app is unsigned otherwise.

## Windows MSI and signing

Each Windows build also produces `transit-<tag>-<name>.msi`, built from `packaging/windows/transit.wxs`
with WiX v5 (`dotnet tool install --global wix --version 5.0.2` in the job; the source uses the WiX
v4 schema, which the WiX v3 on `windows-latest` cannot compile). It installs `transit.exe` and
`audio-bench.exe` per machine into Program Files (UAC prompt), adds a Start Menu shortcut and the
`.transit` and `.transitz` associations, and offers transit under "Open with"
for audio and MIDI files. The zip stays as the portable form. The upgrade code in the `.wxs` never changes.

An MSI version is numeric `major.minor.build`, so the tag `v0.2.0` becomes `0.2.0` and a pre-release
tag such as `v0.1.0-alpha.1` becomes `0.1.0` (the suffix is dropped; the workflow fails if the result
is not three numeric fields). The full version is kept in the installer's comments (Apps and
features) and in `HKLM\Software\transit\Version`. Same-version upgrades are allowed, so successive
pre-releases of one `X.Y.Z` replace each other. Successive Windows MSIs share one product,
so installing a newer one replaces the older.

### Signing

Windows releases are signed with Azure Artifact Signing (a Public Trust certificate profile).
GitHub Actions authenticates to Azure with OIDC: the job presents a short-lived token that Azure
exchanges for a signing session. No client secret, certificate file or password is stored in
GitHub.

What is signed, in this order, in the `windows-x86_64` build job of `release.yml`:

1. `transit.exe` and `audio-bench.exe`, before they go into the MSI and the zip (so both carry the
   signed files). transit ships no DLLs today; the last check below fails the release if an
   unsigned `.exe` or `.dll` is ever added to the package folder the zip is made from. It scans
   that folder and the MSI file itself; a file placed only inside the MSI must be added to the
   signing list when it is added to `transit.wxs`.
2. The MSI.

Every signature is SHA-256 with an RFC 3161 timestamp from `http://timestamp.acs.microsoft.com`
(the certificates are short-lived; the timestamp keeps a signature valid after its certificate
expires). After each signing, and once more over everything that ships (every `.exe`, `.dll` and
`.msi` in the package folder, found by scan), `.github/actions/windows-sign/verify.ps1` requires
`signtool verify /pa /tw` to pass and a timestamp to be present.

When signing happens:

| Run | Windows files |
|---|---|
| A tag (`v*`): a release | Signed. Signing is required: a missing setting, a failed login, a failed signature or a failed verification fails the build job, and `publish` needs that job, so nothing is published. |
| `release.yml` run by hand with **sign** on | Signed, and nothing is published (only a pushed tag publishes, never a manual run). The full-size rehearsal. |
| `release.yml` run by hand with **sign** off | Unsigned when run from a branch; the job says so in a notice. (Run from a tag it signs, and still publishes nothing.) |
| CI on pull requests and `main` (`ci.yml`), local builds | Unsigned. They never request a token and never enter the signing environment. |

`publish` writes `transit-<tag>-SHA256SUMS.txt` after every build job has finished, so the
checksums are of the signed files; the file is submitted for attestation and uploaded with the rest.

#### GitHub configuration

One environment, **`release-signing`** (Settings, Environments):

- Deployment branches and tags: "Selected branches and tags", with the tag rule `v*` and the
  branch `main`. Only a release tag, or a manual run from `main`, can then reach the signing
  identity; a pull request or a feature branch cannot.
- Required reviewers: on. Every job that signs waits for an approval before it starts: the Windows
  build of each tag release, a manual run with **sign** on, and the smoke test. Approve it under
  the run's "Review deployments". Waiting does not count against the job's time limit; a rejected
  or expired request (30 days) fails the Windows build, so nothing is published.
- Environment variables (variables, not secrets: none of these is a credential):

| Variable | Value |
|---|---|
| `AZURE_CLIENT_ID` | Application (client) ID of the app registration or user-assigned managed identity that signs |
| `AZURE_TENANT_ID` | Directory (tenant) ID |
| `AZURE_SUBSCRIPTION_ID` | Subscription of the signing account (optional; login runs without one if it is empty) |
| `ARTIFACT_SIGNING_ENDPOINT` | `https://eus.codesigning.azure.net/` |
| `ARTIFACT_SIGNING_ACCOUNT` | `transit-audio` |
| `ARTIFACT_SIGNING_PROFILE` | `release-signing` |

The old `WINDOWS_CERTIFICATE_PFX` and `WINDOWS_CERTIFICATE_PASSWORD` repository secrets are no
longer read by any workflow; delete them if they exist.

#### Azure configuration

On the identity named by `AZURE_CLIENT_ID`:

- A **federated credential** with issuer `https://token.actions.githubusercontent.com`, audience
  `api://AzureADTokenExchange`, and this subject, exactly:

  ```
  repo:transit-audio@347020133/transit@1428935247:environment:release-signing
  ```

  The repository uses GitHub's immutable subject format (owner and repository IDs after `@`), so
  the plain `repo:transit-audio/transit:environment:release-signing` does not match. The smoke
  test's first step prints the subject its token carries; compare against that if login fails
  with `AADSTS70021` (no matching federated identity).
- The role **Artifact Signing Certificate Profile Signer**, assigned at the certificate profile
  `release-signing` (narrowest) or at the signing account `transit-audio`.

The endpoint must be the one for the account's region: a mismatch fails with 403.

#### Smoke test

**Actions, Signing smoke test, Run workflow** (`signing-smoke.yml`, from `main`). It builds a tiny
executable and DLL, signs them through the same action the release uses, wraps the executable in
a minimal MSI (`packaging/windows/signing-smoke.wxs`), signs that, verifies all three, checks that
an unsigned file is rejected, and uploads the three files as a workflow artifact kept for three
days. It builds no transit code and publishes nothing. Download the artifact and open a file's
Properties, Digital Signatures to see the publisher name Windows will show.

Run it after any change to the Azure or GitHub configuration, and before the first signed tag.

`packaging/windows/sign.ps1` remains as a local tool for signing with a certificate file; the
release workflow does not use it.

A new publisher has no reputation with SmartScreen: until it builds, Windows may still warn on
download ("More info", then "Run anyway"), now naming the publisher instead of "Unknown
publisher". Say in the release notes that the build is signed.

## ASIO

The release has one Windows download (zip and MSI). It carries the native ASIO backend
(in every 64-bit Windows build since ADR 0046), which is SDK-free: no part of the Steinberg ASIO SDK is included, compiled or downloaded. The earlier cpal ASIO
host, which compiled against the Steinberg SDK, has been removed.

Because the zip and MSI ship the native ASIO backend, `README-WINDOWS.txt` in the zip carries the
ASIO trademark line used in the README, the About window and the site (#737): "ASIO is a registered trademark of Steinberg Media Technologies GmbH."
