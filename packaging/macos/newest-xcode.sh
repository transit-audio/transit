#!/usr/bin/env bash
# Print the newest Xcode_<version>.app in /Applications whose major version is exactly 26 (the CI image
# naming, e.g. Xcode_26.3.app), or fail with a message. The release and macOS icon workflows hand it to
# compile-app-icon.sh as TRANSIT_ICON_XCODE: a .icon needs actool from Xcode 26, which is installed on
# the macOS 15 image but is not its default. Exactly 26, not 26 or later: an image that adds Xcode 27
# must not change the release's actool until someone has read the change and edited this line.
#
# Usage: packaging/macos/newest-xcode.sh [dir]   (dir: where to look, default /Applications)
set -euo pipefail
DIR="${1:-/Applications}"
best=""
best_key=0
for app in "$DIR"/Xcode_*.app; do
  v="${app#"$DIR"/Xcode_}"
  v="${v%.app}"
  # Releases only: Xcode_26.3.app, not Xcode_26.4_beta.app or a missing glob.
  [[ "$v" =~ ^([0-9]+)(\.([0-9]+))?(\.([0-9]+))?$ ]] || continue
  major="${BASH_REMATCH[1]}"
  minor="${BASH_REMATCH[3]:-0}"
  patch="${BASH_REMATCH[5]:-0}"
  [ "$((10#$major))" -eq 26 ] || continue
  [ -d "$app/Contents/Developer" ] || continue
  key=$(((10#$major * 1000 + 10#$minor) * 1000 + 10#$patch))
  if [ "$key" -gt "$best_key" ]; then
    best="$app"
    best_key="$key"
  fi
done
if [ -z "$best" ]; then
  echo "error: no Xcode 26 under $DIR (the app icon, assets/app-icon/transit.icon, needs its actool). Installed:" >&2
  ls -d "$DIR"/Xcode*.app >&2 || true
  exit 1
fi
echo "$best"
