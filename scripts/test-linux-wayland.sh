#!/usr/bin/env bash
# Opt-in test with a fresh headless GNOME Shell. Only the private bus and
# the compositor started here may receive the portal approvals.
set -euo pipefail
export EM_WAYLAND_MODULE=tests
case "${1:-}" in
    '') export EM_WAYLAND_TEST=wayland_moves_resizes_closes_and_reopens ;;
    --pencil) export EM_WAYLAND_TEST=pencil_reaches_the_shared_wayland_monitor_without_keyboard_access ;;
    --refresh) export EM_WAYLAND_TEST=gnome_changes_only_the_rate_of_the_second_screen ;;
    --cancel) export EM_WAYLAND_TEST=leaving_the_picker_closes_it_and_the_next_viewer_can_share ;;
    --touch|--touch-fallback)
        # A native GTK3 window on the granted virtual monitor receives the
        # fingers and Deck shortcuts. It runs only in the session below.
        python3 -I -c 'import gi; gi.require_version("Gtk", "3.0"); gi.require_version("Gdk", "3.0")' \
            || { echo "The touch test needs python3-gi with GTK 3" >&2; exit 1; }
        export EM_WAYLAND_MODULE=wayland_touch
        if [[ $1 == --touch ]]; then
            export EM_WAYLAND_TEST=two_fingers_and_deck_shortcuts_reach_a_gtk_window_on_the_granted_second_screen
        else
            export EM_WAYLAND_TEST=a_grant_without_a_touchscreen_keeps_the_pointer_and_shortcuts
        fi ;;
    *) echo "Usage: $0 [--pencil | --refresh | --cancel | --touch | --touch-fallback]" >&2; exit 2 ;;
esac
cd "$(dirname "$0")/.."
work=$(mktemp -d)
remove_work() {
    # The document portal may still be dropping its FUSE mount when
    # dbus-run-session returns. Wait before removing the disposable home.
    for _ in {1..60}; do
        mountpoint -q "$work/run/doc" || break
        sleep .1
    done
    if mountpoint -q "$work/run/doc"; then
        echo "The document portal is still mounted. Keeping $work." >&2
        return 1
    fi
    rm -rf --one-file-system -- "$work"
}
trap remove_work EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_RUNTIME_DIR="$work/run" XDG_CACHE_HOME="$work/cache" XDG_SESSION_TYPE=wayland
export XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_DESKTOP=gnome ETERNAL_TEST_DESKTOP=gnome-headless
export LANG=C.UTF-8 LC_ALL=C.UTF-8 LANGUAGE=C LIBGL_ALWAYS_SOFTWARE=1
unset DISPLAY XAUTHORITY WAYLAND_SOCKET WAYLAND_DISPLAY APPDATA PULSE_SERVER AT_SPI_BUS_ADDRESS
unset GNOME_KEYRING_CONTROL DBUS_SESSION_BUS_ADDRESS PIPEWIRE_REMOTE ETERNAL_CAPTURE
mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_CONFIG_HOME/xdg-desktop-portal"
printf '[preferred]\ndefault=gnome\n' >"$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
dbus-run-session -- bash -euo pipefail <<'TEST'
shell=
cleanup() {
    local result=$? ended=0
    trap - EXIT
    # Shut down the compositor while its bus, portals and PipeWire are
    # still alive. A crash after the last assertion must fail the test.
    if [[ -n $shell ]]; then
        kill -TERM "$shell" 2>/dev/null || result=1
        wait "$shell" || ended=$?
        if (( ended != 0 && ended != 143 )); then
            echo "GNOME Shell exited with status $ended" >&2
            result=1
        fi
    fi
    if (( result != 0 )); then
        for log in shell backend portal pipewire wireplumber; do
            [[ -r "$HOME/$log.log" ]] || continue
            echo "Last messages from $log" >&2
            tail -40 "$HOME/$log.log" >&2
        done
    fi
    jobs -pr | xargs -r kill 2>/dev/null || true
    wait || true
    exit "$result"
}
trap cleanup EXIT
gsettings set org.gnome.desktop.session idle-delay 'uint32 0'
gsettings set org.gnome.desktop.interface toolkit-accessibility true
# GNOME 50 places the headless pointer at (0, 0). Its Activities corner
# can intercept the very first motion and open the overview. Turn off that
# shortcut only in this test's disposable home and private session bus.
gsettings set org.gnome.desktop.interface enable-hot-corners false
pipewire >"$HOME/pipewire.log" 2>&1 &
for i in {1..80}; do [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break; sleep .1; done
wireplumber >"$HOME/wireplumber.log" 2>&1 &
# Only the GTK portal needs the test's AT-SPI driver. Registering the
# private shell as well can crash ATK 2.56 when its object leases expire
# after a monitor is removed. Keep accessibility on for the actual chooser.
# Mutter builds without X11 may omit the backend selection flags.
backends=()
help=$(NO_AT_BRIDGE=1 gnome-shell --help-all)
if grep -Eq -- '^[[:space:]]+--wayland[[:space:]]' <<<"$help"; then backends+=(--wayland); fi
if grep -Eq -- '^[[:space:]]+--no-x11[[:space:]]' <<<"$help"; then backends+=(--no-x11); fi
NO_AT_BRIDGE=1 gnome-shell "${backends[@]}" --headless --virtual-monitor 1024x600 >"$HOME/shell.log" 2>&1 &
shell=$!
export WAYLAND_DISPLAY=wayland-0 GDK_BACKEND=wayland
dbus-update-activation-environment WAYLAND_DISPLAY GDK_BACKEND
gdbus wait --session --timeout 60 org.gnome.Shell || { tail "$HOME/shell.log"; exit 1; }
gdbus wait --session --timeout 60 org.gnome.Mutter.DisplayConfig
gdbus wait --session --timeout 60 org.gnome.Mutter.ScreenCast
gdbus wait --session --timeout 60 org.gnome.Mutter.RemoteDesktop
owner() {
    busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
        GetConnectionUnixProcessID s "$1"
}
[[ "$(owner org.gnome.Mutter.DisplayConfig)" == "u $shell" ]]
/usr/libexec/xdg-desktop-portal-gnome --replace >"$HOME/backend.log" 2>&1 &
backend=$!
gdbus wait --session --timeout 45 org.freedesktop.impl.portal.desktop.gnome
/usr/libexec/xdg-desktop-portal --replace >"$HOME/portal.log" 2>&1 &
gdbus wait --session --timeout 45 org.freedesktop.portal.Desktop
[[ "$(owner org.freedesktop.impl.portal.desktop.gnome)" == "u $backend" ]]
# Use GTK accessibility actions in this test session, never global input.
python3 - "$backend" "$EM_WAYLAND_TEST" <<'PY' &
import pyatspi as at
from gi.repository import GLib
from pathlib import Path
import sys
import time

def children(node):
    yield node
    for child in node:
        if child is not None:
            yield from children(child)

keyboard_pending = sys.argv[2] == "wayland_moves_resizes_closes_and_reopens"
cancel = sys.argv[2] == "leaving_the_picker_closes_it_and_the_next_viewer_can_share"
visible = Path.home() / "picker-visible"
closed = Path.home() / "picker-closed"

def approve():
    global keyboard_pending, cancel
    for app in at.Registry.getDesktop(0):
        if app is None or app.name != "xdg-desktop-portal-gnome" or app.get_process_id() != int(sys.argv[1]):
            continue
        # AT-SPI 2.56 renamed "push button". GNOME 50 uses a switch
        # instead of a checkbox for the same remote interaction grant.
        roles = {"button": "push button", "switch": "check box"}
        items = {}
        for node in children(app):
            role = node.getRoleName()
            # GTK 4.14 exposes mnemonic markers in "_Share" and
            # "Allow Remote _Interaction" over AT-SPI.
            label = (node.name or "").replace("_", "")
            items[(roles.get(role, role), label)] = node
        # The first, keyboard-only request has no monitor chooser.
        if keyboard_pending:
            remote = items.get(("check box", "Allow Remote Interaction"))
            if remote is not None and not remote.getState().contains(at.STATE_CHECKED):
                if remote.getState().contains(at.STATE_SENSITIVE):
                    remote.queryAction().doAction(0)
                return
            for label in ("Allow", "Share"):
                button = items.get(("push button", label))
                if button is not None and button.getState().contains(at.STATE_SENSITIVE):
                    if button.queryAction().doAction(0):
                        keyboard_pending = False
                    return
            return
        # A new dialog can appear before the list of monitors does.
        if ("toggle button", "Virtual Monitor") not in items:
            if cancel and visible.exists() and ("push button", "Share") not in items:
                closed.touch()
                cancel = False
            return
        if cancel:
            # Leave the first prompt unanswered until the host withdraws it.
            if ("push button", "Share") in items and not visible.exists():
                visible.touch()
            return
        for name, role, state in [
            ("Allow Remote Interaction", "check box", at.STATE_CHECKED),
            ("Virtual Monitor", "toggle button", at.STATE_PRESSED),
            ("Share", "push button", None),
        ]:
            item = items.get((role, name))
            if item is None or not item.getState().contains(at.STATE_SENSITIVE):
                return
            if state is None or not item.getState().contains(state):
                item.queryAction().doAction(0)
                return

while True:
    try:
        approve()
    except GLib.Error:
        pass
    time.sleep(.2)
PY
scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored \
    --exact "capture::linux::${EM_WAYLAND_MODULE}::$EM_WAYLAND_TEST" --nocapture | tee "$HOME/result"
grep -q '^test result: ok. 1 passed;' "$HOME/result"
[[ "$(owner org.freedesktop.impl.portal.desktop.gnome)" == "u $backend" ]]
TEST
