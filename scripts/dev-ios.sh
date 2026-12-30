#!/bin/bash
# Build the same optimized EM Dev on every contributor's simulator.
set -euo pipefail
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
cd "$(dirname "$0")/.."

destination='generic/platform=iOS Simulator'
case "$#:${1:-}" in
    0:) udid=$(python3 scripts/ios_simulator.py)
        destination="platform=iOS Simulator,id=$udid" ;;
    1:--build-only) ;;
    *) echo 'Usage: scripts/dev-ios.sh [--build-only]' >&2; exit 2 ;;
esac

revision=local
if git rev-parse --verify HEAD >/dev/null 2>&1; then
    revision=$(git rev-parse --short=12 HEAD)
    git diff --quiet HEAD -- || revision="$revision+dirty"
fi
command -v xcodegen >/dev/null || { echo 'Install XcodeGen with brew install xcodegen.' >&2; exit 1; }
xcodegen generate --spec ios/developer.yml
xcodebuild -quiet -project ios/EternalMonitorDev.xcodeproj -scheme EternalMonitor \
    -configuration Release -destination "$destination" -derivedDataPath ios/build/developer \
    ETERNAL_DEV_REVISION="$revision" build

app='ios/build/developer/Build/Products/Release-iphonesimulator/EM Dev.app'
field() { plutil -extract "$1" raw -o - "$app/Info.plist"; }
id=$(field CFBundleIdentifier)
if [[ $id != com.eternal.monitor.dev || $(field CFBundleName) != 'EM Dev' ||
      $(field EMDistribution) != Developer || $(field EMDevRevision) != "$revision" ||
      $(field CFBundleIcons.CFBundlePrimaryIcon.CFBundleIconName) != DevIcon ]]; then
    echo 'Unexpected app identity or missing Dev artwork. Stopping before installation.' >&2
    exit 1
fi
echo "EM Dev $(field CFBundleShortVersionString) ($(field CFBundleVersion)) · $revision · $app"
if [[ $# -eq 0 ]]; then
    xcrun simctl bootstatus "$udid" -b
    xcrun simctl install "$udid" "$app"
    xcrun simctl launch --terminate-running-process "$udid" "$id"
fi
