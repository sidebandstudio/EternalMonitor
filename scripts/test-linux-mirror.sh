#!/usr/bin/env bash
# The extended test needs a disposable VM with linux-test-dummy.conf under
# /etc/X11. It never reconfigures a running session or a physical connector.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
    "") export ETERNAL_TEST_DESKTOP=xvfb ;;
    --extended)
        cmp scripts/linux-test-dummy.conf /etc/X11/linux-test-dummy.conf
        export ETERNAL_TEST_DESKTOP=xorg ;;
    *) echo "Usage: $0 [--extended]" >&2; exit 2 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/config"
export XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" XDG_SESSION_TYPE=x11
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset DISPLAY XAUTHORITY APPDATA WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
unset GNOME_KEYRING_CONTROL ETERNAL_KEYRING_IN_MEMORY ETERNAL_CAPTURE
server=(xvfb-run -a -s '-screen 0 960x540x24 -noreset -nolisten tcp')
if [[ $ETERNAL_TEST_DESKTOP == xorg ]]; then
    server=()
fi
dbus-run-session -- "${server[@]}" bash -euc '
    if [[ $ETERNAL_TEST_DESKTOP == xorg ]]; then
        export XAUTHORITY="$HOME/.Xauthority"
        export DISPLAY=:149
        touch "$XAUTHORITY"
        xauth add "$DISPLAY" . "$(mcookie)"
        /usr/lib/xorg/Xorg "$DISPLAY" -config linux-test-dummy.conf -noreset \
            -nolisten tcp -auth "$XAUTHORITY" -logfile "$HOME/Xorg.log" &
        server=$!
        trap "kill $server 2>/dev/null || true; wait $server || true" EXIT
        for i in {1..150}; do
            kill -0 "$server"
            xrandr --listmonitors >/dev/null 2>&1 && break
            sleep 0.1
        done
        kill -0 "$server"
        xrandr --listmonitors | grep -q " DUMMY0$"
        xrandr --fb 1280x720
    fi
    printf %s disposable | gnome-keyring-daemon --unlock --components=secrets
    gnome-keyring-daemon --start --components=secrets
    scripts/linux-cargo.sh test --locked -p eternal-host --test linux_mirror -- --ignored
'
