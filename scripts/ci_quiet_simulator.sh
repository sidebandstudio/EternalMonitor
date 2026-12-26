#!/usr/bin/env bash
# Turn off what a simulator does by itself and no test needs. Only on GitHub,
# where the Mac and its simulator are thrown away.
#
#   ci_quiet_simulator.sh UDID    the simulator, booted
#
# A new simulator keeps the three processors busy for ten minutes and more, with
# several hundred threads waiting. With these off that is over after about three.
# Turning off more helps little: without gamed every launch of an app waits ten
# seconds, and with fifty others off the app lost its connection to the tests.
set -euo pipefail
UDID="$1"
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "Not on GitHub: the simulator stays as it is"; exit 0; }
began=$SECONDS
# The Mac indexes the simulator's files. That setting can still be changing on a
# Mac that has just started.
for _ in 1 2 3 4 5; do sudo mdutil -a -i off > /dev/null 2>&1 && break; sleep 2; done
for job in system/com.apple.diagnosticd system/com.apple.apsd \
    "user/$(id -u)/com.apple.healthappd" "user/$(id -u)/com.apple.healthd" \
    "user/$(id -u)/com.apple.triald" "user/$(id -u)/com.apple.sirittsd"; do
    xcrun simctl spawn "$UDID" launchctl bootout "$job" > /dev/null 2>&1 || echo "$job was not running"
done
echo "The simulator is quiet after $((SECONDS - began)) s"
