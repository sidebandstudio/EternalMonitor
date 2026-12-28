#!/usr/bin/env bash
# Test a real X11 desktop without touching the caller's display or keyring.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/config"
export XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" XDG_SESSION_TYPE=x11
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset APPDATA WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS GNOME_KEYRING_CONTROL ETERNAL_KEYRING_IN_MEMORY
export ETERNAL_TEST_DESKTOP=xvfb
dbus-run-session -- xvfb-run -a -s '-screen 0 960x540x24 -noreset -nolisten tcp' bash -ec '
    printf %s disposable | gnome-keyring-daemon --unlock --components=secrets
    gnome-keyring-daemon --start --components=secrets
    scripts/linux-cargo.sh test --locked -p eternal-host --test linux_mirror -- --ignored
'
