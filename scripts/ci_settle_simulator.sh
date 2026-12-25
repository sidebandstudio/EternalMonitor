#!/usr/bin/env bash
# Wait until a simulator that has just started opens a system app quickly twice
# in a row, for at most four minutes.
#
#   ci_settle_simulator.sh UDID    the simulator, booted
set -euo pipefail
UDID="$1"
quick=0 began=$SECONDS
while [ "$quick" -lt 2 ] && [ $((SECONDS - began)) -lt 240 ]; do
    opened=$SECONDS
    if perl -e 'alarm 60; exec @ARGV' xcrun simctl launch --terminate-running-process "$UDID" com.apple.Preferences >/dev/null 2>&1 \
        && [ $((SECONDS - opened)) -le 3 ]; then quick=$((quick + 1)); else quick=0; fi
    echo "Settings opened after $((SECONDS - opened)) s"
    sleep 3
done
xcrun simctl terminate "$UDID" com.apple.Preferences >/dev/null 2>&1 || true
echo "The simulator settled after $((SECONDS - began)) s"
