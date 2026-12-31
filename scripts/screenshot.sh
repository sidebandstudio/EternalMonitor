#!/usr/bin/env bash
set -euo pipefail
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
if [ "$#" -lt 2 ] || { [ "$#" -gt 2 ] && [ "$3" != --assert-pattern ]; }; then
    echo "Usage: $0 <simulator-udid> <output.png> [--assert-pattern [--video WxH]]" >&2
    exit 2
fi
mkdir -p "$(dirname "$2")"
# CoreSimulator can capture the screen but may lack permission to write
# inside the checkout (e.g. a project under Desktop). Stage outside it.
work=$(mktemp -d)
trap 'rm -f "$work/screen.png"; rmdir "$work"' EXIT
xcrun simctl io "$1" screenshot "$work/screen.png"
if [ "$#" -gt 2 ]; then
    "$(dirname "$0")/pixels.sh" "$work/screen.png" "${@:3}"
fi
mv -f "$work/screen.png" "$2"
if [ "$#" -eq 2 ]; then
    python3 -c 'import os,sys; print(os.path.abspath(sys.argv[1]))' "$2"
fi
