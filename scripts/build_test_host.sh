#!/usr/bin/env bash
# Build the PC program the simulator tests stream from, into target/release.
# EM_HOST_COMMIT builds an older one, for the app of this checkout to meet.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOST_SOURCE="$ROOT"
if [ -n "${EM_HOST_COMMIT:-}" ]; then
    HOST_SOURCE="$ROOT/build/older-host"
    git -C "$ROOT" fetch -q --depth 1 origin "$EM_HOST_COMMIT"
    git -C "$ROOT" worktree add --force --detach "$HOST_SOURCE" FETCH_HEAD
fi
# usb-direct: the USB tests point the host at usb_proxy.py.
(cd "$HOST_SOURCE" && CARGO_TARGET_DIR="$ROOT/target" cargo build -q --release -p eternal-host --features usb-direct,test-hooks --locked)
