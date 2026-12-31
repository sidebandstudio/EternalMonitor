#!/usr/bin/env bash
# Build the optimized app the streaming measurements run, into ios/build/e2e.
#   build_stream_app.sh DESTINATION [BUILD SETTING...]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
echo "==> Generating Xcode project"
(cd "$ROOT/ios" && xcodegen generate >/dev/null)
echo "==> Building optimized app for simulator measurements"
xcodebuild build \
    -project "$ROOT/ios/EternalMonitor.xcodeproj" \
    -scheme EternalMonitor -configuration Release \
    -destination "$1" \
    -derivedDataPath "$ROOT/ios/build/e2e" \
    CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY=- -quiet "${@:2}"
