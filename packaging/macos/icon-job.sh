#!/usr/bin/env bash
# The CI icon job (#727), shared by the release workflow and the macos-icon workflow so the two
# cannot drift: check that assets/app-icon/transit.icon is what its generator writes, then compile
# it into <out>/Assets.car and check the result (compile-app-icon.sh, which also prints the
# assetutil listing and keeps it as <out>/assetutil.json).
#
# Runs on a macOS 26 runner with Xcode 26.6 selected explicitly (TRANSIT_ICON_XCODE_VERSION): the job
# passed on 26.6 and Xcode 26's asset compiler crashed on an older toolchain, so the job names the
# Xcode instead of taking whatever the image's default happens to be. The runner image installs
# each Xcode at /Applications/Xcode_<version>.app (the image's published software list, macos-26
# arm64: 26.0.1 to 26.6; the macos-26 image keeps all minor versions of one major, replacing a
# patch release with the next). The script selects it through DEVELOPER_DIR (compile-app-icon.sh
# exports it for actool only) and checks `xcodebuild -version` reports exactly that version. A
# version that is not installed fails with the Xcode apps found; there is no fallback. actool must
# also be major version 26 (TRANSIT_ICON_ACTOOL_MAJOR). To move the pin, read what the newer Xcode
# changes, then change TRANSIT_ICON_XCODE_VERSION's default here.
#
# Usage: packaging/macos/icon-job.sh <out dir>
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:?usage: icon-job.sh <out dir>}"

XCODE_VERSION="${TRANSIT_ICON_XCODE_VERSION:-26.6}"
XCODE_APP="/Applications/Xcode_${XCODE_VERSION}.app"
echo "==> app icon job: macOS $(sw_vers -productVersion), default Xcode $(xcode-select -p), wanted Xcode $XCODE_VERSION"
if [ ! -d "$XCODE_APP/Contents/Developer" ]; then
  echo "error: app icon job: Xcode $XCODE_VERSION is not installed at $XCODE_APP" >&2
  echo "Xcode apps found:" >&2
  ls -d /Applications/Xcode*.app >&2 || echo "  (none)" >&2
  exit 1
fi
got_version="$(DEVELOPER_DIR="$XCODE_APP/Contents/Developer" xcodebuild -version | sed -n '1s/^Xcode //p')"
if [ "$got_version" != "$XCODE_VERSION" ]; then
  echo "error: app icon job: $XCODE_APP reports Xcode '${got_version:-unreadable}', expected '$XCODE_VERSION'" >&2
  exit 1
fi
echo "==> app icon job: selected $XCODE_APP (Xcode $got_version)"
export TRANSIT_ICON_XCODE="$XCODE_APP"
python3 "$ROOT/packaging/macos/app-icon.py" --check
TRANSIT_ICON_ACTOOL_MAJOR=26 bash "$ROOT/packaging/macos/compile-app-icon.sh" "$OUT"
