#!/usr/bin/env bash
# The real app in the simulator with the real PC program, in every role of a
# device with every mode of the PC: proto/testdata/every_role.json.
#   scripts/e2e_every_role.sh wifi|cable
# The program runs without a window and shares a made-up picture. The table
# says what else is made up here, and is checked on a PC before a release.
# For GitHub's machines: on a Mac somebody uses, macOS may ask about incoming
# connections. EM_PREBUILT=1 tests the app that is in EM_DERIVED_DATA, as in
# test_ios.sh.
set -euo pipefail
WAY="${1:?wifi or cable}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
export PATH="$HOME/.cargo/bin:$PATH"
export PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-/opt/homebrew/opt/ffmpeg@7/lib/pkgconfig}"
# Drawing mode needs Pencil support. A regular iPhone omits the setting.
UDID="${EM_SIM_UDID:?use an iPad or iPhone Duo simulator}"
PORT=19880
CABLE=""
case "$WAY" in wifi) ;; cable) CABLE=127.0.0.1:9877 ;; *) echo "wifi or cable, not $WAY" >&2; exit 2 ;; esac
OUT="${EM_OUTPUT_DIR:-$ROOT/build/e2e/every-role-$WAY}"
DERIVED="${EM_DERIVED_DATA:-/tmp/eternalmonitor-every-role}"
mkdir -p "$OUT"
# The program's settings and keys, and the code that pairs: none of it is kept.
PRIVATE="$(mktemp -d /tmp/em-every-role.XXXXXX)"
HOST_PID=""
cleanup() {
    if [ -n "$HOST_PID" ]; then kill "$HOST_PID" 2>/dev/null || true; wait "$HOST_PID" 2>/dev/null || true; fi
    rm -rf "${PRIVATE:?}"
}
trap cleanup EXIT

# The made-up display driver and the clicks from a file are in debug builds
# only. A little optimization keeps the encoder's work small. It is for this
# crate alone, so what GitHub's cache has of the others still fits.
build_program() {
    (cd "$ROOT" && CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}" \
        cargo build -q -p eternal-host --bin eternal-host --features usb-direct,test-hooks --locked \
        --config profile.dev.package.eternal-host.opt-level=1)
}
if [ "${EM_PREBUILT:-0}" = 1 ]; then
    echo "==> Building the program"
    build_program
    xcrun simctl bootstatus "$UDID" -b
    "$ROOT/scripts/ci_quiet_simulator.sh" "$UDID"
    "$ROOT/scripts/ci_settle_simulator.sh" "$UDID"
else
    echo "==> Building the program and the app"
    (cd "$ROOT/ios" && xcodegen generate > /dev/null)
    build_program &
    CARGO=$!
    xcodebuild build-for-testing -project "$ROOT/ios/EternalMonitor.xcodeproj" -scheme EternalMonitor \
        -destination "platform=iOS Simulator,id=$UDID" -parallel-testing-enabled NO -derivedDataPath "$DERIVED" \
        -only-testing:EternalMonitorUITests CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY=- > "$OUT/build.log" 2>&1 || { tail -60 "$OUT/build.log"; exit 1; }
    wait "$CARGO"
fi

echo "==> Starting the program ($WAY)"
mkdir -p "$PRIVATE/state/EternalMonitor" "$PRIVATE/clicks"
echo '{"bitrate_mbps": 4, "target_fps": 30, "start_on_boot": false, "require_pairing": true, "transport_v3": true}' \
    > "$PRIVATE/state/EternalMonitor/settings.json"
APPDATA="$PRIVATE/state" ETERNAL_E2E_DIR="$PRIVATE/clicks" ETERNAL_KEYRING_IN_MEMORY=1 ETERNAL_HEADLESS=1 \
    ETERNAL_CAPTURE=synthetic ETERNAL_AUDIO=synthetic ETERNAL_SYNTH_SIZE=640x360 ETERNAL_ENCODER=libx264 ETERNAL_FPS=30 \
    ETERNAL_USB_DIRECT="$CABLE" "$ROOT/target/debug/eternal-host" "$PORT" > "$OUT/host.log" 2>&1 &
HOST_PID=$!
for _ in $(seq 300); do [ -f "$PRIVATE/clicks/now.json" ] && break; sleep 0.2; done
[ -f "$PRIVATE/clicks/now.json" ] || { tail -30 "$OUT/host.log"; echo "FAIL: the program didn't start" >&2; exit 1; }

RUNFILE=$(python3 - "$DERIVED/Build/Products" "$PRIVATE/clicks" "$ROOT/proto/testdata/every_role.json" "$WAY" "127.0.0.1:$PORT" <<'PY'
import os,pathlib,plistlib,sys
runfile=max(pathlib.Path(sys.argv[1]).glob('*.xctestrun'),key=lambda p:p.stat().st_mtime)
data=plistlib.loads(runfile.read_bytes())
data['EternalMonitorUITests'].setdefault('EnvironmentVariables',{}).update(
    EM_ROLE_DIR=sys.argv[2],EM_ROLE_TABLE=sys.argv[3],EM_ROLE_WAY=sys.argv[4],EM_ROLE_HOST=sys.argv[5])
# No film of every test, as in test_ios.sh.
if os.environ.get('GITHUB_ACTIONS')=='true': data['EternalMonitorUITests']['PreferredScreenCaptureFormat']='screenshots'
runfile.write_bytes(plistlib.dumps(data))
print(runfile)
PY
)
# As in test_ios.sh: GitHub's machines stand still for seconds now and then.
again=()
if [ "${GITHUB_ACTIONS:-}" = true ]; then again=(-retry-tests-on-failure -test-iterations 2); fi
RESULT="$PRIVATE/tests.xcresult"
status=0
xcodebuild test-without-building -xctestrun "$RUNFILE" -destination "platform=iOS Simulator,id=$UDID" \
    -parallel-testing-enabled NO -resultBundlePath "$RESULT" ${again[@]+"${again[@]}"} \
    -only-testing:EternalMonitorUITests/EveryRoleTests > "$OUT/tests.log" 2>&1 || status=$?
grep -E "^ROLE |EveryRoleTests\.swift:[0-9]+: error|^Test Case .*(passed|failed)|Executed " "$OUT/tests.log" || true
[ ${#again[@]} = 0 ] || python3 "$ROOT/scripts/ios_second_tries.py" "$OUT/tests.log"
xcrun xcresulttool export attachments --path "$RESULT" --output-path "$OUT/pictures" > /dev/null || true
# The films of a failed test are 60 MB each.
rm -f "$OUT"/pictures/*.mp4
APP_DATA=$(xcrun simctl get_app_container "$UDID" com.eternal.monitor data 2>/dev/null) || APP_DATA=""
[ -z "$APP_DATA" ] || cp "$APP_DATA/tmp/eternal-e2e.log" "$OUT/app.log" 2>/dev/null || true
[ "$status" = 0 ] || { tail -40 "$OUT/tests.log"; exit "$status"; }
# Each row twice over: afresh, and by either side while connected.
python3 - "$OUT/tests.log" "$ROOT/proto/testdata/every_role.json" "$WAY" <<'PY'
import json,re,sys
met=set(re.findall(r'^ROLE ok +(\w+) (\w+) with (\w+), (fresh|by the device|by the computer),',open(sys.argv[1],errors='replace').read(),re.M))
rows=json.load(open(sys.argv[2]))['rows']
missing=[(r['device'],r['computer'],how) for r in rows for how in ('fresh','by the device','by the computer')
         if (sys.argv[3],r['device'],r['computer'],how) not in met]
if missing: sys.exit(f'FAIL: never met: {missing}')
print(f'PASS: {len(rows)} combinations over {sys.argv[3]}, each afresh and by either side')
PY
