#!/usr/bin/env bash
# The tray icon and its notification fallback on a fresh, private session bus.
# The bus has no service files, so nothing on it can start a real panel or
# notification server, and the desktop's own bus is never used.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux ]] || { echo "Run this on Linux." >&2; exit 1; }
command -v dbus-run-session >/dev/null || { echo "Install dbus-run-session (dbus-daemon)." >&2; exit 1; }
bus=$(mktemp -d)
trap 'rm -r -f -- "$bus"' EXIT
cat >"$bus/session.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir=$bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
filter=gui::tray::linux::bus_tests
env -u DISPLAY -u WAYLAND_DISPLAY -u XDG_ACTIVATION_TOKEN \
    dbus-run-session --config-file "$bus/session.conf" -- bash -eu -c '
        export ETERNAL_TEST_TRAY_BUS="$DBUS_SESSION_BUS_ADDRESS"
        exec scripts/linux-cargo.sh test --locked -p eternal-host --lib -- \
            --ignored --exact --test-threads=1 \
            '"$filter"'::the_tray_registers_acts_follows_the_window_and_comes_back_with_the_watcher \
            '"$filter"'::the_notification_hands_over_only_its_own_token
    '
