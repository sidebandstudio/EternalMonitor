#!/usr/bin/env bash
# Run the actual crossing script in an isolated, software-rendered Plasma
# session. Never signal a window, pointer, or service on the user's desktop.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
remove_work() {
    # The portal may still be dropping its FUSE mount as the bus stops.
    for _ in {1..60}; do
        mountpoint -q "$work/runtime/doc" || break
        sleep .1
    done
    if mountpoint -q "$work/runtime/doc"; then
        echo "The document portal is still mounted. Keeping $work." >&2
        return 1
    fi
    rm -rf --one-file-system -- "$work"
}
trap remove_work EXIT
export HOME="$work" XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config"
export XDG_STATE_HOME="$work/var" XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache"
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true
export LIBGL_ALWAYS_SOFTWARE=1 QT_QPA_PLATFORM=wayland NO_AT_BRIDGE=1
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS AT_SPI_BUS_ADDRESS
unset PIPEWIRE_REMOTE PULSE_SERVER XAUTHORITY KDE_SESSION_UID
mkdir -m 700 "$XDG_RUNTIME_DIR"
dbus-run-session -- bash -euo pipefail <<'TEST'
kwin_wayland --virtual --width 1024 --height 600 --no-global-shortcuts \
    --socket wayland-0 >"$HOME/shell.log" 2>&1 &
shell=$!
cleanup() {
    local result=$? status=0
    trap - EXIT
    kill -TERM "$shell" 2>/dev/null || result=1
    wait "$shell" || status=$?
    # KWin's signal handler exits with SIGTERM (15) on Plasma 6.3.
    if (( status != 0 && status != 15 && status != 143 )); then result=1; fi
    jobs -pr | xargs -r kill 2>/dev/null || true
    wait || true
    if (( result != 0 )); then tail -30 "$HOME/shell.log" >&2; fi
    exit "$result"
}
trap cleanup EXIT
export WAYLAND_DISPLAY=wayland-0
gdbus wait --session --timeout 30 org.kde.KWin
[[ $(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
    GetConnectionUnixProcessID s org.kde.KWin) == "u $shell" ]]
kw() {
    qdbus6 org.kde.KWin /Scripting "org.kde.kwin.Scripting.$@"
}
run_script() {
    local id
    id=$(kw loadScript "$HOME/$1.js" "$1")
    [[ $id =~ ^[0-9]+$ ]]
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run
}
# The host's D-Bus connection goes away even if it cannot run its Drop
# handler. Use a real temporary bus peer and the same unique-name format.
gdbus monitor --session --dest org.kde.KWin > /dev/null &
peer=$!
for i in {1..100}; do
    address=$(busctl --user --no-legend list | awk -v pid="$peer" '$2 == pid && $1 ~ /^:/ { print $1 }')
    [[ -n $address ]] && break
    sleep .05
done
[[ $address =~ ^:[0-9]+\.[0-9]+$ ]]
for name in active interrupted; do
    destination=org.kde.KWin
    if [[ $name == interrupted ]]; then destination=$address; fi
    sed "s/DESTINATION/$destination/g; s/SCRIPT_NAME/$name/g" \
        host/src/capture/linux/kwin.js > "$HOME/$name.js"
    run_script "$name"
    [[ $(kw isScriptLoaded "$name") == true ]]
done
# Deliver the signal inside the test compositor. No synthesized input.
echo 'workspace.cursorPosChanged();' > "$HOME/first.js"
run_script first
sleep .25
[[ $(kw isScriptLoaded interrupted) == true ]]
kill -KILL "$peer"
wait "$peer" 2>/dev/null || [[ $? == 137 ]]
# The script checks the owner's name at most once in five seconds.
sleep 5.1
cp "$HOME/first.js" "$HOME/next.js"
run_script next
for i in {1..60}; do
    [[ $(kw isScriptLoaded interrupted) == false ]] && break
    sleep .05
done
[[ $(kw isScriptLoaded interrupted) == false ]]
[[ $(kw isScriptLoaded active) == true ]]
[[ $(kw unloadScript active) == true ]]
echo "KWin released the interrupted host's cursor watcher and kept the live one."
TEST
