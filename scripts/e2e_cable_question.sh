#!/usr/bin/env bash
# e2e_cable_question.sh <name of the app> : for a throwaway branch.
# The app as it is built from this checkout, with the program as it is and with
# the one from before.
set -euo pipefail
APP="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-/opt/homebrew/opt/ffmpeg@7/lib/pkgconfig}"
UDID="${EM_SIM_UDID:?}"; OUT="$ROOT/build/e2e/question"; DERIVED=/tmp/eternalmonitor-question; PORT=19880
mkdir -p "$OUT"
PRIVATE="$(mktemp -d /tmp/em-question.XXXXXX)"; HOST_PID=""
stop() { if [ -n "$HOST_PID" ]; then kill "$HOST_PID" 2>/dev/null || true; wait "$HOST_PID" 2>/dev/null || true; fi; HOST_PID=""; }
trap stop EXIT
(cd ios && xcodegen generate > /dev/null)
build() { CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_PROFILE_DEV_DEBUG=0 cargo build -q -p eternal-host --bin eternal-host --features usb-direct,test-hooks --locked; cp target/debug/eternal-host "$PRIVATE/host-$1"; }
( build new; git apply -R .github/question/pc.patch; build before ) & CARGO=$!
xcodebuild build-for-testing -project ios/EternalMonitor.xcodeproj -scheme EternalMonitor -destination "platform=iOS Simulator,id=$UDID" \
    -parallel-testing-enabled NO -derivedDataPath "$DERIVED" -only-testing:EternalMonitorUITests CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY=- > "$OUT/build.log" 2>&1 || { tail -60 "$OUT/build.log"; exit 1; }
wait "$CARGO"
bad=0
for pc in new before; do
    for n in 1 2 3 4 5 6; do
        # Every other time the tap comes as soon as the question is there.
        after=$(( n % 2 == 0 ? 8 : 0 ))
        dir="$PRIVATE/$pc-$n"; log="$OUT/$pc-$n"
        mkdir -p "$dir/state/EternalMonitor" "$dir/clicks"
        echo '{"bitrate_mbps": 4, "target_fps": 30, "start_on_boot": false, "require_pairing": true, "transport_v3": true}' > "$dir/state/EternalMonitor/settings.json"
        xcrun simctl terminate "$UDID" com.eternal.monitor 2>/dev/null || true
        xcrun simctl uninstall "$UDID" com.eternal.monitor || true
        xcrun simctl keychain "$UDID" reset
        APPDATA="$dir/state" ETERNAL_E2E_DIR="$dir/clicks" ETERNAL_KEYRING_IN_MEMORY=1 ETERNAL_HEADLESS=1 ETERNAL_CAPTURE=synthetic ETERNAL_AUDIO=synthetic \
            ETERNAL_SYNTH_SIZE=640x360 ETERNAL_ENCODER=libx264 ETERNAL_FPS=30 ETERNAL_USB_DIRECT=127.0.0.1:9877 "$PRIVATE/host-$pc" "$PORT" > "$log.host.log" 2>&1 & HOST_PID=$!
        python3 - "$DERIVED/Build/Products" "$dir/clicks" "$after" > "$PRIVATE/runfile" <<'PY'
import pathlib,plistlib,sys
f=max(pathlib.Path(sys.argv[1]).glob('*.xctestrun'),key=lambda p:p.stat().st_mtime); d=plistlib.loads(f.read_bytes())
d['EternalMonitorUITests'].setdefault('EnvironmentVariables',{}).update(EM_ROLE_DIR=sys.argv[2],EM_TAP_AFTER=sys.argv[3])
f.write_bytes(plistlib.dumps(d)); print(f)
PY
        xcodebuild test-without-building -xctestrun "$(cat "$PRIVATE/runfile")" -destination "platform=iOS Simulator,id=$UDID" -parallel-testing-enabled NO \
            -only-testing:EternalMonitorUITests/CableQuestionTests > "$log.tests.log" 2>&1 || bad=$((bad+1))
        stop
        lines=$(sed 's/\x1b\[[0-9;]*m//g' "$log.host.log" | sed '/Paired an iPad/q' | grep -c "USB tunnel connected" || true)
        echo "app $APP, PC $pc, $n: $(grep -E '^PAIR |error:' "$log.tests.log" | head -1 | cut -c1-200); $lines lines over the cable until it was paired"
    done
done
echo "$bad failed"
