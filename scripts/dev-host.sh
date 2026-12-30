#!/bin/bash
# Test the real host and pairing flow on macOS without a signing profile.
# Pairings stay in memory. The other settings live in a disposable folder.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $(uname -s) != Darwin ]]; then
    echo 'This test pattern launcher needs macOS. See CONTRIBUTING.md for Windows.' >&2
    exit 1
fi
session=$(mktemp -d "${TMPDIR:-/tmp}/em-dev.XXXXXXXX")
trap 'rm -rf "$session"' EXIT
echo 'EM Dev · test pattern · temporary settings and pairings'
APPDATA="$session" ETERNAL_CAPTURE=synthetic ETERNAL_AUDIO=synthetic ETERNAL_KEYRING_IN_MEMORY=1 \
    cargo run --locked -p eternal-host --profile developer --features developer,test-hooks
