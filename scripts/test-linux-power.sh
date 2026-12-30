#!/usr/bin/env bash
# Route only this test's system-bus calls to a fresh, private daemon.
set -euo pipefail
cd "$(dirname "$0")/.."
exec dbus-run-session -- bash -eu -c '
    export DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS"
    export ETERNAL_TEST_POWER_BUS="$DBUS_SESSION_BUS_ADDRESS"
    exec scripts/linux-cargo.sh test --locked -p eternal-host --test power_goodbye \
        -- --ignored --exact logind::sleep_wake_shutdown_and_cancellation
'
