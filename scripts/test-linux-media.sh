#!/usr/bin/env bash
# Test loopback, Deck and the camera on a private PipeWire graph in a VM.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/config"
export XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache"
mkdir -m 700 "$XDG_RUNTIME_DIR"
# Keep the private WirePlumber instance off the VM's audio hardware.
# Its null output will exercise the same graph even with a virtual sound card.
mkdir -p "$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d"
cat >"$XDG_CONFIG_HOME/wireplumber/wireplumber.conf.d/90-test-isolation.conf" <<'EOF'
wireplumber.profiles = {
    main = {
        monitor.alsa = disabled
        monitor.alsa-midi = disabled
        monitor.bluez = disabled
        monitor.bluez-midi = disabled
    }
}
EOF
unset DISPLAY XAUTHORITY WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
unset PULSE_SERVER PULSE_RUNTIME_PATH PULSE_SINK PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
export PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native" PIPEWIRE_REMOTE=pipewire-0
dbus-run-session -- bash -euc '
    pipewire >"$HOME/pipewire.log" 2>&1 &
    pw=$!
    for i in {1..80}; do [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break; sleep .1; done
    wireplumber >"$HOME/wireplumber.log" 2>&1 &
    wp=$!
    pipewire-pulse >"$HOME/pulse.log" 2>&1 &
    pulse=$!
    trap "kill $pulse $wp $pw 2>/dev/null || true; wait || true" EXIT
    for i in {1..100}; do
        [[ $(pactl get-default-sink 2>/dev/null) == auto_null ]] && break
        sleep 0.1
    done
    if [[ $(pactl get-default-sink) != auto_null ]]; then
        echo "Run this test in a disposable VM with only a null sink." >&2
        exit 1
    fi
    export ETERNAL_TEST_AUDIO=null
    scripts/linux-cargo.sh build --locked -p eternal-host --bin eternal-host
    export ETERNAL_TEST_AUDIO_HOST="${CARGO_TARGET_DIR:-$PWD/target}/debug/eternal-host"
    scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored \
        device_only_sound_survives_the_move_and_releases_the_output \
        monitor_delivers_output deck_changes_only_the_test_sink \
        connected_viewer_receives_only_requested_frames --test-threads=1
'
