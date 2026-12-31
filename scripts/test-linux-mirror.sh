#!/usr/bin/env bash
# The extended test needs a disposable VM with linux-test-dummy.conf under
# /etc/X11. It never reconfigures a running session or a physical connector.
set -euo pipefail
cd "$(dirname "$0")/.."
export ETERNAL_TEST_TWO_BUILDS=0
case "${1:-}" in
    "") export ETERNAL_TEST_DESKTOP=xvfb ;;
    --separate-builds) export ETERNAL_TEST_DESKTOP=xvfb ETERNAL_TEST_TWO_BUILDS=1 ;;
    --translated-port) export ETERNAL_TEST_DESKTOP=xvfb-translated ;;
    --extended)
        cmp scripts/linux-test-dummy.conf /etc/X11/linux-test-dummy.conf
        export ETERNAL_TEST_DESKTOP=xorg ;;
    --touch)
        # A disposable VM only. This variant needs device hotplug to let
        # XInput see the test touchscreen. Never enable it on a live desk.
        sed 's/"AutoAddDevices" "false"/"AutoAddDevices" "true"/' scripts/linux-test-dummy.conf \
            | cmp - /etc/X11/linux-test-touch.conf
        [[ -w /dev/uinput ]] || { echo "The test user needs /dev/uinput" >&2; exit 1; }
        export ETERNAL_TEST_DESKTOP=xorg-touch ;;
    *) echo "Usage: $0 [--translated-port|--extended|--touch|--separate-builds]" >&2; exit 2 ;;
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
if [[ $ETERNAL_TEST_DESKTOP == xorg* ]]; then
    server=()
fi
dbus-run-session -- "${server[@]}" bash -euc '
    # Creating a host for the Xorg tests can activate Secret Service.
    # Unlock this private keyring before any host tries to use it.
    if [[ $ETERNAL_TEST_DESKTOP != xorg-touch ]]; then
        printf %s disposable | gnome-keyring-daemon --unlock --components=secrets
        gnome-keyring-daemon --start --components=secrets
    fi
    if [[ $ETERNAL_TEST_DESKTOP == xorg* ]]; then
        export XAUTHORITY="$HOME/.Xauthority"
        export DISPLAY=:149
        touch "$XAUTHORITY"
        xauth add "$DISPLAY" . "$(mcookie)"
        config=linux-test-dummy.conf
        if [[ $ETERNAL_TEST_DESKTOP == xorg-touch ]]; then config=linux-test-touch.conf; fi
        /usr/lib/xorg/Xorg "$DISPLAY" -config "$config" -noreset \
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
        if [[ $ETERNAL_TEST_DESKTOP == xorg-touch ]]; then
            scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored --nocapture \
                direct_multitouch_reaches_the_second_screen_and_lifts_on_disconnect \
                xorg_pen_contacts_end_before_a_menu_click_or_a_middle_drag \
                pencil_moves_the_pointer_from_the_main_monitor_to_the_ipad --test-threads=1
            exit
        fi
        scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored \
            xorg_changes_only_the_rate_of_the_second_screen \
            xorg_mirror_changes_capture_rate_without_changing_the_monitor \
            xorg_removes_the_second_screen_even_when_the_canvas_already_fits \
            xorg_moves_rotates_crosses_and_removes_the_own_screen \
            xorg_tablet_points_and_releases_without_a_native_pen \
            xorg_releases_held_keys_and_buttons_before_closing_the_input_client --test-threads=1
    fi
    scripts/linux-cargo.sh test --locked -p eternal-host --test linux_mirror -- --ignored
    if [[ $ETERNAL_TEST_TWO_BUILDS == 1 ]]; then
        # The same home and keyring must hold two independent pairings.
        # SearchItems gives object paths only. No key contents leave the service.
        find_item() {
            busctl --user call org.freedesktop.secrets /org/freedesktop/secrets \
                org.freedesktop.Secret.Service SearchItems "a{ss}" 2 \
                application "$1" purpose transport-v3
        }
        stable=$(find_item com.sidebandstudio.eternalmonitor)
        [[ $stable == "aoao 1 "* ]]
        [[ $(find_item com.sidebandstudio.eternalmonitor.dev) == "aoao 0 0" ]]
        scripts/linux-cargo.sh test --locked -p eternal-host --features developer --test linux_mirror -- --ignored
        dev=$(find_item com.sidebandstudio.eternalmonitor.dev)
        [[ $dev == "aoao 1 "* && $dev != "$stable" ]]
        [[ $(find_item com.sidebandstudio.eternalmonitor) == "$stable" ]]
        [[ -d "$XDG_CONFIG_HOME/EternalMonitor/credentials" ]]
        [[ -d "$XDG_CONFIG_HOME/EternalMonitor Dev/credentials" ]]
        echo "Regular and Dev pairings use different stores and keyring items."
    fi
'
