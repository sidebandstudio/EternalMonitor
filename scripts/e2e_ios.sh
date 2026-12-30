#!/usr/bin/env bash
# End-to-end system test on a Mac: the real host binary (synthetic capture,
# libx264, headless) streams over localhost UDP to the real iPad app running
# in the Simulator. Success = the app decodes and renders >= EM_WANT_DECODED
# frames at the synthetic source's resolution, proven via the app's
# machine-readable E2E log milestones.
#
# Requirements: Xcode (DEVELOPER_DIR aware), xcodegen, Rust toolchain,
# the ffmpeg@7 Homebrew keg. See README "Development on macOS".
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
export PATH="$HOME/.cargo/bin:$PATH"
export PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-/opt/homebrew/opt/ffmpeg@7/lib/pkgconfig}"

SIM_NAME="${EM_SIM_NAME:-iPad Pro 11-inch (M4)}"
PORT="${EM_PORT:-9876}"
WANT_DECODED="${EM_WANT_DECODED:-120}"
TIMEOUT_SECS="${EM_TIMEOUT:-120}"
# EM_CODEC=hevc runs the same system test over H.265: the host prefers HEVC
# (ETERNAL_HEVC=1 → libx265 via the variant table) and the app's VideoToolbox
# session software-decodes it in the simulator.
# EM_ENCODER=videotoolbox streams through the macOS host's direct
# VideoToolbox encoder instead of libx264 (needs a Mac with a hardware encoder).
CODEC="${EM_CODEC:-h264}"
TRANSPORT="${EM_TRANSPORT:-udp}"
AUDIO="${EM_AUDIO:-0}"
# EM_PRIVATE=1 pairs with the host's QR code. The cable-only row instead
# taps Pair on the simulator and measures a reconnect to the same PC.
PRIVATE="${EM_PRIVATE:-0}"
case "$TRANSPORT" in udp|usb|takeover) ;; *) echo "Invalid EM_TRANSPORT: $TRANSPORT" >&2; exit 2;; esac
SIZE="${EM_SIZE:-640x360}"
SYNTH_W="${SIZE%x*}"
SYNTH_H="${SIZE#*x}"
# An odd size streams without its last column or row.
VIDEO_W=$((SYNTH_W / 2 * 2))
VIDEO_H=$((SYNTH_H / 2 * 2))
SCENARIO="${EM_SCENARIO:-$CODEC-$TRANSPORT}"
OUT="${EM_OUTPUT_DIR:-$ROOT/build/e2e/$SCENARIO}"
SHOT="${EM_SCREENSHOT:-$ROOT/build/screenshots/e2e-$SCENARIO.png}"
REMOTE_HOST="${EM_REMOTE_HOST:-}"
MIN_FPS="${EM_MIN_FPS:-55}"
FPS_GATE="${EM_FPS_GATE:-enforce}"
MIN_SECONDS="${EM_DURATION:-0}"
STARTED=$SECONDS
mkdir -p "$OUT" "$(dirname "$SHOT")"
APP_LOG="$OUT/app.log"
HOST_LOG="$OUT/host.log"
rm -f "$OUT/result.json"

HOST_PID=""
MONITOR_PID=""
PROXY_PID=""
PROFILE_PID=""
SOAK_PID=""
APP_PID=""
UDID=""
INSTALL_DIR=""
CONSENT_RUN=""
# CoreSimulator can stall `simctl terminate` and app-container lookups
# indefinitely, holding the next row behind a finished measurement.
bounded() {
    local limit=$1 ticks=0 pid
    shift
    "$@" &
    pid=$!
    while kill -0 "$pid" 2>/dev/null; do
        if [ "$ticks" -ge $((limit * 4)) ]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
            echo "Timed out after ${limit}s: $*" >&2
            return 124
        fi
        sleep 0.25
        ticks=$((ticks + 1))
    done
    wait "$pid"
}
# Stop the exact app process this run launched, never another simulator's.
stop_app() {
    if [ -n "$APP_PID" ] && ps -ww -o command= -p "$APP_PID" 2>/dev/null \
        | grep -q "/Devices/$UDID/.*/EternalMonitor.app/EternalMonitor"; then
        kill -TERM "$APP_PID" 2>/dev/null || true
        for _ in $(seq 20); do
            kill -0 "$APP_PID" 2>/dev/null || return 0
            sleep 0.25
        done
        kill -KILL "$APP_PID" 2>/dev/null || true
        return 0
    fi
    bounded 15 xcrun simctl terminate "$UDID" com.eternal.monitor 2>/dev/null || true
}
# Stop the host before the app. An app that goes first leaves the host to
# expire the client's liveness instead of ending the session at shutdown.
# EM_STOP_REMOTE_HOST=1 does the same for a host started by remote.sh.
stop_host() {
    if [ -n "$HOST_PID" ]; then
        kill -TERM "$HOST_PID" 2>/dev/null || true
        for _ in $(seq 40); do
            kill -0 "$HOST_PID" 2>/dev/null || break
            sleep 0.25
        done
        if kill -0 "$HOST_PID" 2>/dev/null; then kill -KILL "$HOST_PID" 2>/dev/null || true; fi
        wait "$HOST_PID" 2>/dev/null || true
    fi
    if [ "${EM_STOP_REMOTE_HOST:-0}" = 1 ]; then
        "$ROOT/scripts/win/remote.sh" stop-host || return 1
    fi
}
cleanup() {
    status=$?
    trap - EXIT
    if [ -n "$SOAK_PID" ]; then
        kill "$SOAK_PID" 2>/dev/null || true
        wait "$SOAK_PID" || status=1
    fi
    [ -n "$PROFILE_PID" ] && kill "$PROFILE_PID" 2>/dev/null || true
    [ -n "$PROFILE_PID" ] && wait "$PROFILE_PID" 2>/dev/null || true
    [ -n "$MONITOR_PID" ] && kill "$MONITOR_PID" 2>/dev/null || true
    [ -n "$MONITOR_PID" ] && wait "$MONITOR_PID" 2>/dev/null || true
    [ -n "$PROXY_PID" ] && kill "$PROXY_PID" 2>/dev/null || true
    stop_host || status=1
    [ -n "$UDID" ] && stop_app
    # A QR code isn't kept.
    if [ -f "$HOST_LOG" ]; then sed -i '' '/^E2E_QR /d' "$HOST_LOG"; fi
    # The live log is a hard link into the app container. Detach the retained
    # copy before another test launch truncates the simulator's log in place.
    if [ -f "$APP_LOG" ]; then
        cp "$APP_LOG" "$APP_LOG.snapshot" && mv "$APP_LOG.snapshot" "$APP_LOG" || status=1
    fi
    [ -n "$INSTALL_DIR" ] && rm -rf "$INSTALL_DIR"
    [ -z "${CONSENT_RUN:-}" ] || rm -f "$CONSENT_RUN"
    if [ "$status" -ne 0 ]; then
        python3 - "$OUT/result.json" "$SCENARIO" "$((SECONDS - STARTED))" <<'PY'
import json,pathlib,sys
p=pathlib.Path(sys.argv[1])
r=json.loads(p.read_text()) if p.exists() else {}
r.update(scenario=sys.argv[2], status='FAIL', elapsed=int(sys.argv[3]))
p.write_text(json.dumps(r, indent=2)+'\n')
PY
        echo "FAIL: evidence at $OUT" >&2
    fi
    exit "$status"
}
trap cleanup EXIT

# Resolve the exact simulator before building. A name-only Xcode destination
# implicitly selects OS:latest, which may differ from the runtime under test.
UDID="${EM_SIM_UDID:-}"
if [ -z "$UDID" ]; then
UDID=$(xcrun simctl list -j devices available | /usr/bin/python3 -c '
import json, sys
data = json.load(sys.stdin)["devices"]
name = sys.argv[1]
for devices in data.values():
    for device in devices:
        if device["name"] == name:
            print(device["udid"]); sys.exit(0)
sys.exit(1)
' "$SIM_NAME")
fi

if [ "${EM_SKIP_BUILD:-0}" != 1 ]; then
"$ROOT/scripts/build_stream_app.sh" "platform=iOS Simulator,id=$UDID"
if [ -z "$REMOTE_HOST" ]; then
    echo "==> Building host"
    (cd "$ROOT" && cargo build -q --release -p eternal-host --features usb-direct,test-hooks --locked)
fi
fi
APP="$ROOT/ios/build/e2e/Build/Products/Release-iphonesimulator/EternalMonitor.app"
[ -d "$APP" ] || { echo "FAIL: app bundle not found at $APP"; exit 1; }

"$ROOT/scripts/pixels.sh" --prepare
CONNECT_HOST="${REMOTE_HOST:-127.0.0.1}"
USB_DIRECT=""
USB_PORT=0
ALLOW_USB=NO
MEASURE_LINK=udp
AUTOCONNECT="$CONNECT_HOST:$PORT"
if [ "$TRANSPORT" != udp ]; then
    # Multiple simulators share this Mac's loopback, including the default
    # cable port. Only connect the test host to this row's own listener.
    ports=$(python3 "$ROOT/scripts/usb_proxy.py" --fixture-ports "${EM_USB_PORT:-0}")
    read -r USB_PORT PROXY_PORT <<< "$ports"
    MEASURE_LINK=usb
    ALLOW_USB=YES
    if [ "$TRANSPORT" = usb ]; then
        USB_DIRECT=127.0.0.1:$USB_PORT
        AUTOCONNECT=""
    else
        USB_DIRECT=127.0.0.1:$PROXY_PORT
    fi
fi
MEASUREMENT_ARGS=(--link "$MEASURE_LINK")
if [ "$TRANSPORT" = takeover ]; then MEASUREMENT_ARGS+=(--max-switch-ms 1000); fi

echo "==> Booting simulator: $SIM_NAME"

xcrun simctl bootstatus "$UDID" -b >/dev/null

INSTALLED_APP=$(bounded 30 xcrun simctl get_app_container "$UDID" com.eternal.monitor app 2>/dev/null || true)
if [ -n "$INSTALLED_APP" ] && diff -qr "$APP" "$INSTALLED_APP" >/dev/null 2>&1; then
    echo "==> Reusing identical installed app"
else
    echo "==> Installing app"
    # Installing the same bundle for every row repeatedly triggers simulator
    # installation work during the next stream. Compare the whole bundle so
    # changed code, resources or signatures always cause a fresh install.
    # Stage outside a protected Desktop checkout for Simulator's helper.
    INSTALL_DIR="$(mktemp -d /tmp/em-e2e-install.XXXXXX)"
    ditto "$APP" "$INSTALL_DIR/EternalMonitor.app"
    xcrun simctl install "$UDID" "$INSTALL_DIR/EternalMonitor.app"
fi
bounded 15 xcrun simctl terminate "$UDID" com.eternal.monitor 2>/dev/null || true

HEVC_FLAG=0
[ "$CODEC" = "hevc" ] && HEVC_FLAG=1
if [ -z "$REMOTE_HOST" ]; then
mkdir -p "$OUT/state/EternalMonitor"
# The pairings of an earlier run: their keys went with it.
rm -rf "$OUT/state/EternalMonitor/credentials"
python3 - "$OUT/state/EternalMonitor/settings.json" "${EM_BITRATE_MBPS:-15}" "$AUDIO" "$PRIVATE" <<'PY'
import json,sys
with open(sys.argv[1], 'w') as f:
    json.dump(dict(bitrate_mbps=float(sys.argv[2]), target_fps=60, start_on_boot=False,
                   stream_audio=sys.argv[3]=='1', require_pairing=False,
                   transport_v3=sys.argv[4]=='1'), f)
PY
echo "==> Starting host on 127.0.0.1:$PORT (synthetic ${SYNTH_W}x${SYNTH_H}, codec=$CODEC, headless)"
APPDATA="$OUT/state" \
ETERNAL_KEYRING_IN_MEMORY=1 \
ETERNAL_HEADLESS=1 \
ETERNAL_E2E_LOG=1 \
ETERNAL_USB_DIRECT="$USB_DIRECT" \
ETERNAL_CAPTURE=synthetic \
ETERNAL_AUDIO=synthetic \
ETERNAL_SYNTH_SIZE="${SYNTH_W}x${SYNTH_H}" \
ETERNAL_ENCODER="${EM_ENCODER:-libx264}" \
ETERNAL_HEVC="$HEVC_FLAG" \
ETERNAL_FPS="${ETERNAL_FPS:-60}" \
    "$ROOT/target/release/eternal-host" "$PORT" >"$HOST_LOG" 2>&1 &
HOST_PID=$!
fi

if [ "${EM_SOAK:-0}" != 1 ]; then
python3 - "$OUT/resources.log" <<'PY' &
import datetime, signal, subprocess, sys, time
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
with open(sys.argv[1], 'w') as out:
    while True:
        out.write(datetime.datetime.now(datetime.timezone.utc).isoformat()+'\n')
        out.flush()
        # Names and resource use only; command arguments may contain secrets.
        subprocess.run(['ps','-axo','pid,pcpu,pmem,comm'], stdout=out, check=True)
        time.sleep(2)
PY
MONITOR_PID=$!
fi

PRIVATE_ARGS=(-privateConnection NO)
if [ "$PRIVATE" = 1 ]; then
    PRIVATE_ARGS=(-privateConnection YES)
    if [ -n "$AUTOCONNECT" ]; then
        for _ in $(seq 60); do
            grep -q '^E2E_QR ' "$HOST_LOG" && break
            sleep 0.5
        done
        AUTOCONNECT=$(sed -n 's/^E2E_QR //p' "$HOST_LOG" | tail -1 | sed -E "s#//[^?]*#//$CONNECT_HOST:$PORT#")
        [ -n "$AUTOCONNECT" ] || { echo "FAIL: the host showed no QR code"; exit 1; }
    fi
fi

if [ "$PRIVATE" = 1 ] && [ "$TRANSPORT" = usb ]; then
    echo "==> Agreeing to pair on the simulator. The test PC must be unlocked."
    if [ "${EM_PREBUILT:-0}" != 1 ]; then
        EM_BUILD_ONLY=1 "$ROOT/scripts/test_ios.sh" -only-testing:EternalMonitorUITests
    fi
    PRODUCTS="${EM_DERIVED_DATA:-/tmp/eternalmonitor-ios-tests}/Build/Products"
    CONSENT_RUN=$(PYTHONPATH="$ROOT/scripts" python3 - "$PRODUCTS" "$USB_PORT" "$APP" <<'PY'
from ios_test_run import make_run
import sys
print(make_run(sys.argv[1], {"EM_USB_CONSENT_PORT": sys.argv[2]}, ui_app=sys.argv[3], screenshots=True))
PY
)
    if ! bounded 240 xcodebuild test-without-building -xctestrun "$CONSENT_RUN" \
        -destination "platform=iOS Simulator,id=$UDID" -parallel-testing-enabled NO \
        -only-testing:EternalMonitorUITests/CableConsentTests/testPairWithNewCablePC \
        > "$OUT/consent.log" 2>&1 || ! grep -q '^CABLE_CONSENT_OK$' "$OUT/consent.log"; then
        echo "FAIL: simulator pairing did not complete. Check the test PC's lock state and consent.log."
        exit 1
    fi
fi

# Read the app's identical milestone mirror directly, after XCTest has
# finished installing and running the consent app, if any.
APP_DATA=$(bounded 30 xcrun simctl get_app_container "$UDID" com.eternal.monitor data)
SIM_LOG="$APP_DATA/tmp/eternal-e2e.log"
rm -f "$SIM_LOG" "$APP_LOG"
touch "$SIM_LOG"
ln "$SIM_LOG" "$APP_LOG"

echo "==> Launching app: transport=$TRANSPORT, autoconnect=${AUTOCONNECT%%\?*}, private=$PRIVATE"
LAUNCH_RESULT=$(SIMCTL_CHILD_EM_AUTOCONNECT="$AUTOCONNECT" \
SIMCTL_CHILD_EM_USB_PORT="$USB_PORT" \
SIMCTL_CHILD_EM_E2E_LOG=1 \
SIMCTL_CHILD_EM_UDP_BACKEND="${EM_UDP_BACKEND:-}" \
    bounded 60 xcrun simctl launch "$UDID" com.eternal.monitor -didSeeOnboarding YES -allowUSB "$ALLOW_USB" -returnToLastPC NO \
        -playPCaudio "$AUDIO" -targetFPS "${EM_TARGET_FPS:-60}" \
        "${PRIVATE_ARGS[@]}")
APP_PID="${LAUNCH_RESULT##*: }"
[[ "$APP_PID" =~ ^[0-9]+$ ]] || { echo "Missing app PID: $LAUNCH_RESULT" >&2; exit 1; }
if [ "${EM_SOAK:-0}" = 1 ]; then
    SOURCE=(--host-pid "$HOST_PID")
    if [ -n "$REMOTE_HOST" ]; then SOURCE=(--remote "$ROOT/scripts/win/remote.sh"); fi
    python3 "$ROOT/scripts/soak_sample.py" "${SOURCE[@]}" --app-pid "$APP_PID" \
        --log "$APP_LOG" --output "$OUT/resources.jsonl" > "$OUT/sampler.log" 2>&1 &
    SOAK_PID=$!
fi

if [ "$TRANSPORT" = takeover ]; then
    echo "==> Waiting for WiFi frames before attaching the USB fixture"
    elapsed=0
    until python3 "$ROOT/scripts/e2e_stats.py" "$APP_LOG" --link udp --min-frames 120; do
        sleep 1
        elapsed=$((elapsed + 1))
        [ "$elapsed" -lt "$TIMEOUT_SECS" ] || { echo "FAIL: initial WiFi stream missing"; exit 1; }
    done
    python3 "$ROOT/scripts/usb_proxy.py" --port "$PROXY_PORT" --target "$USB_PORT" > "$OUT/usb-proxy.log" 2>&1 &
    PROXY_PID=$!
fi

# Optional bounded stack sampling for throughput investigations. The sampler
# targets only this row's host and records stacks, never process arguments.
if [ "${EM_PROFILE_HOST:-0}" = 1 ] && [ -n "$HOST_PID" ]; then
    sample "$HOST_PID" 5 10 -file "$OUT/host-stacks.txt" > "$OUT/profile.log" 2>&1 &
    PROFILE_PID=$!
fi

echo "==> Waiting for $WANT_DECODED decoded frames (timeout ${TIMEOUT_SECS}s)"
elapsed=0
decoded=0
until python3 "$ROOT/scripts/e2e_stats.py" "$APP_LOG" --link "$MEASURE_LINK" --min-frames "$WANT_DECODED" --duration "$MIN_SECONDS"; do
    sleep 2
    elapsed=$((elapsed + 2))
    # Audio milestones carry their own decoded= count; report video frames.
    decoded=$(grep 'E2E_STATS' "$APP_LOG" | grep -o 'decoded=[0-9]*' | tail -1 | cut -d= -f2 || true)
    decoded=${decoded:-0}
    if [ "$elapsed" -ge "$TIMEOUT_SECS" ]; then
        echo "FAIL: only $decoded decoded frames after ${TIMEOUT_SECS}s"
        echo "----- app milestones -----"; tail -20 "$APP_LOG"
        echo "----- host log -----"; tail -30 "$HOST_LOG"
        # Collect only after failure so sampling cannot affect the measured row.
        # The launch result identifies this simulator app, never another test's app.
        # With developer mode off, attaching waits on an authorization prompt
        # that nobody can answer on a headless Mac.
        bounded 30 sample "$APP_PID" 3 10 -file "$OUT/app-stall-stacks.txt" > "$OUT/app-stall-sample.log" 2>&1 || true
        bounded 60 xcrun simctl spawn "$UDID" log show --style compact --info --last 3m \
            --predicate 'subsystem == "com.eternal.monitor"' > "$OUT/app-diagnostics.log" 2>&1 || true
        exit 1
    fi
done

# Freeze the measured interval before screenshot and pixel-analysis work can
# consume CPU on the same machine as the simulator and synthetic host.
MEASURED_LOG="$OUT/measured.log"
cp "$APP_LOG" "$MEASURED_LOG"
FROZEN_AT=$(python3 -c 'import time; print(time.time())')
if [ -n "$SOAK_PID" ]; then
    kill "$SOAK_PID"
    wait "$SOAK_PID"
    SOAK_PID=""
fi

first_frame=$(grep 'E2E_FIRST_FRAME' "$MEASURED_LOG" | grep -m1 "link=$MEASURE_LINK" || true)
decoder_kind=$(grep -m1 'E2E_DECODER' "$MEASURED_LOG" || true)
last_stats=$(grep 'E2E_STATS' "$MEASURED_LOG" | tail -1)
if [ -z "$first_frame" ]; then
    echo "FAIL: no first frame on $MEASURE_LINK"; exit 1
fi
if [ "$TRANSPORT" = takeover ] && ! grep -q 'superseding session in place' "$HOST_LOG"; then
    echo "FAIL: host did not preserve the session during USB takeover"; exit 1
fi

if [ "$PRIVATE" = 1 ] && ! grep -q 'Paired an iPad' "$HOST_LOG"; then
    echo "FAIL: the connection wasn't private"; exit 1
fi

if ! grep -q "w=$VIDEO_W h=$VIDEO_H" <<<"$last_stats"; then
    echo "FAIL: decoded resolution mismatch: $last_stats (expected ${VIDEO_W}x${VIDEO_H})"
    exit 1
fi

HEVC_ENCODER=libx265
[ "${EM_ENCODER:-}" = videotoolbox ] && HEVC_ENCODER="HEVC (VideoToolbox)"
if [ -z "$REMOTE_HOST" ] && [ "$CODEC" = "hevc" ] && ! grep -qF "$HEVC_ENCODER" "$HOST_LOG"; then
    echo "FAIL: hevc requested but the host never opened an HEVC encoder session"
    echo "----- host log -----"; tail -30 "$HOST_LOG"
    exit 1
fi

if [ -z "$REMOTE_HOST" ] && [ "${ETERNAL_ABR:-1}" = 0 ]; then
    python3 - "$HOST_LOG" "${EM_BITRATE_MBPS:-15}" <<'PYBITRATE'
import pathlib,re,sys
text=re.sub(r'\x1b\[[0-9;]*m','',pathlib.Path(sys.argv[1]).read_text())
opened=[line for line in text.splitlines() if 'Encoder opened' in line]
rates=[int(m.group(1)) for line in opened if (m:=re.search(r'\bbitrate=(\d+)',line))]
expected=round(float(sys.argv[2])*1_000_000)
if not rates or any(rate!=expected for rate in rates):
    sys.exit(f'Fixed bitrate mismatch: opened {rates}, expected {expected}')
PYBITRATE
fi

pattern=(--assert-pattern)
if [ "$SCENARIO" = R-vdd ]; then
    pattern+=(--assert-vdd-pattern)
fi
"$ROOT/scripts/screenshot.sh" "$UDID" "$SHOT" "${pattern[@]}" --video "${VIDEO_W}x${VIDEO_H}" > "$OUT/pixels.json"
python3 "$ROOT/scripts/e2e_stats.py" "$MEASURED_LOG" --output "$OUT/result.json" \
    --scenario "$SCENARIO" --screenshot "$SHOT" --elapsed "$((SECONDS - STARTED))" \
    --min-frames "$WANT_DECODED" --duration "$MIN_SECONDS" --min-fps "$MIN_FPS" \
    --fps-gate "$FPS_GATE" \
    "${MEASUREMENT_ARGS[@]}" \
    --max-drop-ratio "${EM_MAX_DROP_RATIO:-0.02}" --require-repairs "${EM_REQUIRE_REPAIRS:-0}"
if [ "$AUDIO" = 1 ]; then
    # The FPS gate also covers startup audio deadlines: both measure whether
    # the simulator left the host enough CPU, not packet delivery. The host log
    # is still live; the checker bounds its drop sequences by the iPad's
    # frozen sequence range, so later host drops are outside the measurement.
    # It waits up to 10 s for host stats logged late enough to cover that range.
    AUDIO_ARGS=(--scheduling-gate "$FPS_GATE")
    if [ -z "$REMOTE_HOST" ]; then
        AUDIO_ARGS+=(--host-log "$HOST_LOG" --frozen-at "$FROZEN_AT" --host-wait 10)
    fi
    python3 "$ROOT/scripts/e2e_audio_stats.py" "$MEASURED_LOG" --output "$OUT/result.json" "${AUDIO_ARGS[@]}"
fi
echo "PASS: $(grep 'E2E_STATS' "$MEASURED_LOG" | tail -1)"
echo "      $first_frame"
echo "      $decoder_kind"
echo "      Evidence: $OUT"
