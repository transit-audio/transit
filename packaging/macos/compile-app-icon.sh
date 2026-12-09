#!/usr/bin/env bash
# Compile assets/app-icon/transit.icon into <out>/Assets.car with actool from Xcode 26 or later, and
# check the result (#727). package.sh copies only Assets.car into transit.app; the CI icon job
# (icon-job.sh) runs this on a macOS 26 runner and hands Assets.car to the release's packaging.
#
# Usage: packaging/macos/compile-app-icon.sh <out dir>
#
#   TRANSIT_ICON_XCODE         an Xcode.app to take actool from, for this script only (its
#                              DEVELOPER_DIR never reaches the caller, so the binary keeps the default
#                              toolchain and SDK). Unset: the Xcode that xcode-select names.
#   TRANSIT_ICON_ACTOOL_MAJOR  if set, actool's major version must be exactly this (CI sets 26, so an
#                              image whose default moves to a later Xcode fails loudly instead of
#                              changing the release's compiler unread). Unset: 26 or later.
#
# Xcode 26's asset compiler runs a helper (AssetCatalogAgent) that crashed on a macOS 15 host
# (IBPlatformToolFailureException, "The tool closed the connection"), though Apple lists macOS 15.6
# as supported for Xcode 26.0 to 26.3. Compile on macOS 26.
#
# The out dir also keeps actool's partial Info.plist, its own .icns (never shipped: ours is the one
# in assets/app-icon) and the assetutil listing, for the job log.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:?usage: compile-app-icon.sh <out dir>}"
# actool names the icon after the .icon folder; keep in sync with CFBundleIconName in Info.plist.in.
NAME=transit
ICON="$ROOT/assets/app-icon/$NAME.icon"
# Keep in sync with MACOSX_DEPLOYMENT_TARGET in package.sh.
MIN_MACOS=11.0

fail() { echo "error: app icon: $*" >&2; exit 1; }

[ -f "$ICON/icon.json" ] || fail "$ICON/icon.json is missing (python3 packaging/macos/app-icon.py writes it)"

if [ -n "${TRANSIT_ICON_XCODE:-}" ]; then
  [ -d "$TRANSIT_ICON_XCODE/Contents/Developer" ] ||
    fail "TRANSIT_ICON_XCODE=$TRANSIT_ICON_XCODE is not an Xcode app (no Contents/Developer)"
  export DEVELOPER_DIR="$TRANSIT_ICON_XCODE/Contents/Developer"
fi
echo "==> app icon: actool from $(xcode-select -p 2>/dev/null || true)${DEVELOPER_DIR:+ (DEVELOPER_DIR=$DEVELOPER_DIR)}"

rm -rf "$OUT"
mkdir -p "$OUT"

# actool prints its version as a plist; a .icon needs short-bundle-version 26 or later (the
# icontool helper that ships in Xcode 26).
xcrun actool --version >"$OUT/actool-version.plist" ||
  fail "xcrun actool not found; install Xcode 26 or later, or point TRANSIT_ICON_XCODE at one"
version="$(/usr/libexec/PlistBuddy -c 'Print :com.apple.actool.version:short-bundle-version' "$OUT/actool-version.plist" 2>/dev/null || true)"
major="${version%%.*}"
case "$major" in
  '' | *[!0-9]*)
    cat "$OUT/actool-version.plist" >&2
    fail "could not read actool's version (above)" ;;
esac
if [ -n "${TRANSIT_ICON_ACTOOL_MAJOR:-}" ] && [ "$major" != "$TRANSIT_ICON_ACTOOL_MAJOR" ]; then
  echo "Installed Xcode apps:" >&2
  ls -d /Applications/Xcode*.app >&2 || true
  fail "actool $version is not major version $TRANSIT_ICON_ACTOOL_MAJOR (TRANSIT_ICON_ACTOOL_MAJOR); set TRANSIT_ICON_XCODE to an Xcode $TRANSIT_ICON_ACTOOL_MAJOR app from the list above, or change the pin after reading what the newer Xcode changes"
fi
if [ "$major" -lt 26 ]; then
  fail "actool $version is too old: compiling $NAME.icon needs Xcode 26 or later (set TRANSIT_ICON_XCODE to an Xcode 26 app)"
fi
echo "==> app icon: actool $version"

if ! xcrun actool "$ICON" --compile "$OUT" --app-icon "$NAME" --include-all-app-icons \
  --platform macosx --target-device mac --minimum-deployment-target "$MIN_MACOS" \
  --output-partial-info-plist "$OUT/partial.plist" \
  --output-format human-readable-text --notices --warnings --errors; then
  fail "actool could not compile $ICON (output above). If it crashed (IBPlatformToolFailureException, AssetCatalogAgent), this macOS is likely too old for Xcode $major's asset compiler: compile on macOS 26, or pass a prebuilt Assets.car to package.sh through TRANSIT_ICON_CAR"
fi

[ -s "$OUT/Assets.car" ] || fail "actool wrote no Assets.car into $OUT"
[ -f "$OUT/partial.plist" ] || fail "actool wrote no partial Info.plist"
echo "==> app icon: actool's partial Info.plist (not merged; Info.plist.in carries the keys)"
plutil -p "$OUT/partial.plist"
got="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIconName' "$OUT/partial.plist" 2>/dev/null || true)"
[ "$got" = "$NAME" ] || fail "actool's partial Info.plist names CFBundleIconName '${got:-missing}', expected '$NAME'"

# The catalog's contents, for the log. Only that assetutil reads it and that it holds the icon's name
# are asserted: which appearance names a .icon catalog lists is not established yet.
if ! assetutil --info "$OUT/Assets.car" >"$OUT/assetutil.json"; then
  fail "assetutil could not read $OUT/Assets.car"
fi
grep -q "\"$NAME\"" "$OUT/assetutil.json" || {
  cat "$OUT/assetutil.json" >&2
  fail "assetutil lists nothing named '$NAME' in Assets.car (listing above)"
}
echo "==> app icon: Assets.car ($(wc -c <"$OUT/Assets.car" | tr -d ' ') bytes), assetutil --info:"
cat "$OUT/assetutil.json"
echo "==> app icon: appearances listed:"
grep -o '"Appearance" *: *"[^"]*"' "$OUT/assetutil.json" | sort | uniq -c || echo "    (no Appearance keys)"
