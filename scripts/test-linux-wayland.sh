#!/usr/bin/env bash
# Opt-in test with a fresh headless GNOME Shell. Only the private bus and
# the compositor started here may receive the portal approvals.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
remove_work() {
    # The document portal may still be dropping its FUSE mount when
    # dbus-run-session returns. Wait before removing the disposable home.
    for i in {1..60}; do
        mountpoint -q "$work/run/doc" || break
        sleep .1
    done
    rm -rf -- "$work"
}
trap remove_work EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_RUNTIME_DIR="$work/run" XDG_CACHE_HOME="$work/cache" XDG_SESSION_TYPE=wayland
export XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_DESKTOP=gnome ETERNAL_TEST_DESKTOP=gnome-headless
export LANG=C.UTF-8 LC_ALL=C.UTF-8 LANGUAGE=C LIBGL_ALWAYS_SOFTWARE=1
unset DISPLAY XAUTHORITY WAYLAND_SOCKET WAYLAND_DISPLAY APPDATA PULSE_SERVER AT_SPI_BUS_ADDRESS
unset GNOME_KEYRING_CONTROL DBUS_SESSION_BUS_ADDRESS PIPEWIRE_REMOTE ETERNAL_CAPTURE
mkdir -pm 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/xdg-desktop-portal"
printf '[preferred]\ndefault=gnome\n' >"$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
dbus-run-session -- bash -euo pipefail <<'TEST'
cleanup() {
    jobs -pr | xargs -r kill 2>/dev/null || true
    wait || true
}
trap cleanup EXIT
gsettings set org.gnome.desktop.session idle-delay 'uint32 0'
gsettings set org.gnome.desktop.interface toolkit-accessibility true
pipewire >"$HOME/pipewire.log" 2>&1 &
for i in {1..80}; do [[ -S "$XDG_RUNTIME_DIR/pipewire-0" ]] && break; sleep .1; done
wireplumber >"$HOME/wireplumber.log" 2>&1 &
gnome-shell --no-x11 --headless --wayland --virtual-monitor 1024x600 >"$HOME/shell.log" 2>&1 &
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
python3 - "$backend" <<'PY' &
import pyatspi as at
from gi.repository import GLib
import sys
import time

def children(node):
    yield node
    for child in node:
        if child is not None:
            yield from children(child)

keyboard_pending = True

def approve():
    global keyboard_pending
    for app in at.Registry.getDesktop(0):
        if app is None or app.name != "xdg-desktop-portal-gnome" or app.get_process_id() != int(sys.argv[1]):
            continue
        # AT-SPI 2.56 reports "button" for the older "push button" role.
        items = {("push button" if n.getRoleName() == "button" else n.getRoleName(), n.name): n
                 for n in children(app)}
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
    wayland_moves_resizes_closes_and_reopens --nocapture
TEST
