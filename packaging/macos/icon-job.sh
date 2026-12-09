#!/usr/bin/env bash
# The CI icon job (#727), shared by the release workflow and the macos-icon workflow so the two
# cannot drift: check that assets/app-icon/transit.icon is what its generator writes, then compile
# it into <out>/Assets.car and check the result (compile-app-icon.sh, which also prints the
# assetutil listing and keeps it as <out>/assetutil.json).
#
# Runs on a macOS 26 runner with its default Xcode: Xcode 26's asset compiler crashed on the
# macOS 15 image. actool must be major version 26 exactly (TRANSIT_ICON_ACTOOL_MAJOR); when an
# image's default moves on, the job fails with the installed list instead of compiling with an
# Xcode nobody has read about. TRANSIT_ICON_XCODE, if the workflow sets it, picks another Xcode.
#
# Usage: packaging/macos/icon-job.sh <out dir>
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:?usage: icon-job.sh <out dir>}"

echo "==> app icon job: macOS $(sw_vers -productVersion), default Xcode $(xcode-select -p)"
python3 "$ROOT/packaging/macos/app-icon.py" --check
TRANSIT_ICON_ACTOOL_MAJOR=26 bash "$ROOT/packaging/macos/compile-app-icon.sh" "$OUT"
