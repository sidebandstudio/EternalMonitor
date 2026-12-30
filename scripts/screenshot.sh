#!/usr/bin/env bash
set -euo pipefail
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
if [ "$#" -ne 2 ]; then
    echo "Usage: $0 <simulator-udid> <output.png>" >&2
    exit 2
fi
mkdir -p "$(dirname "$2")"
# CoreSimulator can capture the screen but may lack permission to write
# inside the checkout (e.g. a project under Desktop). Stage outside it.
work=$(mktemp -d)
trap 'rm -f "$work/screen.png"; rmdir "$work"' EXIT
xcrun simctl io "$1" screenshot "$work/screen.png"
mv -f "$work/screen.png" "$2"
python3 -c 'import os,sys; print(os.path.abspath(sys.argv[1]))' "$2"
