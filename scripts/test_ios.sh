#!/usr/bin/env bash
# Run unit/UI tests and retain the result bundle, screenshots, and pixel checks.
#
# CI builds the app once and tests it on many simulators at the same time:
#   EM_BUILD_ONLY=1  builds for any simulator into EM_DERIVED_DATA and stops.
#   EM_PREBUILT=1    tests the app that is there. A test that streams uses the
#                    PC program in target/release as it is.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
# A build for any simulator needs none.
UDID=""
if [ "${EM_BUILD_ONLY:-0}" != 1 ]; then
    UDID=$(python3 "$ROOT/scripts/ios_simulator.py")
fi
# CoreSimulator can stall cloning a runner out of a Desktop checkout on a
# remote Mac. Keep test products in the temporary directory, outside Desktop.
DERIVED="${EM_DERIVED_DATA:-/tmp/eternalmonitor-ios-tests}"
STAMP="${EM_TEST_STAMP:-$(date +%Y%m%d-%H%M%S)}"
TEST_ROOT="${EM_UI_EVIDENCE_DIR:-$ROOT/build}"
RESULT="$TEST_ROOT/ios-tests-$STAMP.xcresult"
SHOTS="$TEST_ROOT/screenshots/ui-$STAMP"
LOG="$TEST_ROOT/ios-tests-$STAMP.log"
mkdir -p "$ROOT/build" "$TEST_ROOT" "$SHOTS"
HOST_PID=""
USB_HOST_PID=""
PAIR_HOST_PID=""
PAIR_HOST_LOG="$ROOT/build/ios-ui-pairing-host-$STAMP.log"
USB_PROXY_PID=""
RUNFILE=""
cleanup() {
    [ -z "$RUNFILE" ] || rm -f "$RUNFILE"
    [ -n "$HOST_PID" ] && kill "$HOST_PID" 2>/dev/null || true
    [ -n "$HOST_PID" ] && wait "$HOST_PID" 2>/dev/null || true
    [ -n "$PAIR_HOST_PID" ] && kill "$PAIR_HOST_PID" 2>/dev/null || true
    [ -n "$USB_HOST_PID" ] && kill "$USB_HOST_PID" 2>/dev/null || true
    [ -n "$USB_PROXY_PID" ] && kill "$USB_PROXY_PID" 2>/dev/null || true
}
trap cleanup EXIT
# Only the selected UI classes that connect need streaming fixtures.
NEED_STREAM=0
NEED_LIFECYCLE=0
NEED_USB=0
NEED_PAIRING=0
SELECTED=0
for argument in "$@"; do
    case "$argument" in
        -only-testing:EternalMonitorTests*|-only-testing:EternalMonitorUITests/ConnectScreenTests*|-only-testing:EternalMonitorUITests/SettingsTests*|-only-testing:EternalMonitorUITests/WelcomeTests*|-only-testing:EternalMonitorUITests/WhatsNewUITests*|-only-testing:EternalMonitorUITests/UpdateBannerTests*|-only-testing:EternalMonitorUITests/DisplayStateTests*|-only-testing:EternalMonitorUITests/ControlPanelTests*|-only-testing:EternalMonitorUITests/PairingLandscapeTests*|-only-testing:EternalMonitorUITests/LowScreenTests*|-only-testing:EternalMonitorUITests/DeckScreenTests*|-only-testing:EternalMonitorUITests/QuickMenuUITests*|-only-testing:EternalMonitorUITests/TourTests*|-only-testing:EternalMonitorUITests/CameraScreenTests*) SELECTED=1 ;;
        -only-testing:EternalMonitorUITests/StreamLifecycleTests*) SELECTED=1; NEED_STREAM=1; NEED_LIFECYCLE=1 ;;
        -only-testing:EternalMonitorUITests/PairingFlowTests*) SELECTED=1; NEED_PAIRING=1 ;;
        -only-testing:EternalMonitorUITests/DeckRealPCTests*) SELECTED=1 ;;
        -only-testing:EternalMonitorUITests/DuoFoldTests*) SELECTED=1; NEED_STREAM=1; NEED_PAIRING=1 ;;
        -only-testing:EternalMonitorUITests/USBStreamTests*) SELECTED=1; NEED_STREAM=1; NEED_USB=1 ;;
        -only-testing:EternalMonitorUITests/UITestLaunchingTests*) SELECTED=1 ;;
        -only-testing:EternalMonitorUITests) SELECTED=0; break ;;
        -only-testing:*) SELECTED=1; NEED_STREAM=1 ;;
    esac
done
if [ "$SELECTED" = 0 ]; then NEED_STREAM=1; NEED_LIFECYCLE=1; NEED_USB=1; NEED_PAIRING=1; fi
if [ "$NEED_LIFECYCLE" = 1 ]; then
    export EM_LIFECYCLE_DIR="${EM_LIFECYCLE_DIR:-$ROOT/build/ui-lifecycle-$STAMP}"
    mkdir -p "$EM_LIFECYCLE_DIR"
fi
PRODUCTS="$DERIVED/Build/Products"
if [ "${EM_PREBUILT:-0}" = 1 ]; then
    # Newer than its source now, so the next line does not compile it.
    cp "$PRODUCTS/px" "$ROOT/build/px"
fi
"$ROOT/scripts/pixels.sh" --prepare
if [ "${EM_BUILD_ONLY:-0}" != 1 ]; then
    xcrun simctl bootstatus "$UDID" -b
    # A new iPhone simulator covers its first keyboard with an introduction to
    # slide-to-type, which takes the taps meant for the keyboard bar.
    xcrun simctl spawn "$UDID" defaults write com.apple.keyboard.preferences DidShowContinuousPathIntroduction -bool true
fi
# A simulator that has just started stays busy for minutes, and the first test to
# open the app ran into XCTest's own time limit. Nothing is compiled here in the
# meantime, so turn off what no test needs, and wait until a system app opens
# quickly twice in a row.
if [ "${EM_PREBUILT:-0}" = 1 ] && [ "${EM_SETTLE:-1}" = 1 ]; then
    if [ "${EM_QUIET:-1}" = 1 ]; then "$ROOT/scripts/ci_quiet_simulator.sh" "$UDID"; fi
    "$ROOT/scripts/ci_settle_simulator.sh" "$UDID"
fi
if [ "${EM_PREBUILT:-0}" != 1 ]; then
    (cd "$ROOT/ios" && xcodegen generate)
    destination=(-destination "platform=iOS Simulator,id=$UDID")
    if [ "${EM_BUILD_ONLY:-0}" = 1 ]; then destination=(-destination "generic/platform=iOS Simulator" ARCHS=arm64); fi
    # Compiling while a software encoder and a newly booting simulator compete
    # for the runner's three CPUs can starve both the host and UI automation.
    if ! xcodebuild build-for-testing -project "$ROOT/ios/EternalMonitor.xcodeproj" -scheme EternalMonitor \
        "${destination[@]}" -parallel-testing-enabled NO -enableCodeCoverage NO \
        -derivedDataPath "$DERIVED" CODE_SIGNING_ALLOWED=YES CODE_SIGN_IDENTITY=- "$@" > "$LOG" 2>&1; then
        tail -60 "$LOG"
        exit 1
    fi
fi
if [ "${EM_BUILD_ONLY:-0}" = 1 ]; then
    cp "$ROOT/build/px" "$PRODUCTS/px"
    echo "Built for testing: $PRODUCTS"
    exit 0
fi
# On a remote desktop run the actual PC is already serving the tests.
# Only build the local host if this selection starts a local fixture.
if [ "$NEED_USB" = 1 ] ||
   { [ "$NEED_STREAM" = 1 ] && [ -z "${EM_INPUT_HOST:-}" ]; } ||
   { [ "$NEED_PAIRING" = 1 ] && [ -z "${EM_PAIRING_HOST:-}" ]; }; then
    export PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-/opt/homebrew/opt/ffmpeg@7/lib/pkgconfig}"
    if [ "${EM_PREBUILT:-0}" != 1 ]; then
        "$ROOT/scripts/build_test_host.sh"
    elif [ ! -x "$ROOT/target/release/eternal-host" ]; then
        echo "These tests stream, and there is no PC program in target/release" >&2
        exit 1
    fi
    python3 - "$ROOT" <<'PYSETTINGS'
import json,pathlib,sys
for name in ['ui-state', 'ui-usb-state']:
    path=pathlib.Path(sys.argv[1])/'build'/name/'EternalMonitor'/'settings.json'
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_text(json.dumps(dict(bitrate_mbps=15,target_fps=60,start_on_boot=False,require_pairing=False)))
PYSETTINGS
    if [ "$NEED_STREAM" = 1 ] && [ -z "${EM_INPUT_HOST:-}" ]; then
    HOST_COMMAND=("$ROOT/target/release/eternal-host" 19875)
    if [ -n "${EM_LIFECYCLE_DIR:-}" ]; then
        HOST_COMMAND=(python3 "$ROOT/scripts/lifecycle_host.py" "$EM_LIFECYCLE_DIR" "${HOST_COMMAND[@]}")
    fi
    APPDATA="$ROOT/build/ui-state" ETERNAL_HEADLESS=1 ETERNAL_TRANSPORT_V3=0 ETERNAL_CAPTURE=synthetic \
        ETERNAL_SYNTH_SIZE=640x360 ETERNAL_ENCODER=libx264 ETERNAL_FPS=60 \
        ETERNAL_DROP=0.03 ETERNAL_REORDER=0.01 ETERNAL_INPUT_RECORDER_LOG=1 \
        "${HOST_COMMAND[@]}" > "$ROOT/build/ios-ui-host-$STAMP.log" 2>&1 &
    HOST_PID=$!
    fi
    if [ "$NEED_USB" = 1 ]; then
    python3 "$ROOT/scripts/usb_proxy.py" --control-port 19874 --target 19879 > "$ROOT/build/ios-usb-proxy-$STAMP.log" 2>&1 &
    USB_PROXY_PID=$!
    APPDATA="$ROOT/build/ui-usb-state" ETERNAL_HEADLESS=1 ETERNAL_TRANSPORT_V3=0 ETERNAL_CAPTURE=synthetic \
        ETERNAL_SYNTH_SIZE=640x360 ETERNAL_ENCODER=libx264 ETERNAL_FPS=60 \
        ETERNAL_USB_DIRECT=127.0.0.1:19873 \
        "$ROOT/target/release/eternal-host" 19877 > "$ROOT/build/ios-ui-usb-host-$STAMP.log" 2>&1 &
    USB_HOST_PID=$!
    fi
    if [ "$NEED_PAIRING" = 1 ] && [ -z "${EM_PAIRING_HOST:-}" ]; then
        mkdir -p "$ROOT/build/ui-pairing-state/EternalMonitor"
        python3 - "$ROOT/build/ui-pairing-state/EternalMonitor/settings.json" "${EM_PRIVATE:-0}" <<'PYPAIR'
import json,pathlib,sys
pathlib.Path(sys.argv[1]).write_text(json.dumps(dict(bitrate_mbps=15,target_fps=60,start_on_boot=False,require_pairing=True,
                                                         transport_v3=sys.argv[2]=="1")))
PYPAIR
        APPDATA="$ROOT/build/ui-pairing-state" ETERNAL_KEYRING_IN_MEMORY=1 ETERNAL_HEADLESS=1 ETERNAL_CAPTURE=synthetic \
            ETERNAL_SYNTH_SIZE=640x360 ETERNAL_ENCODER=libx264 ETERNAL_FPS=60 \
            "$ROOT/target/release/eternal-host" 19878 > "$PAIR_HOST_LOG" 2>&1 &
        PAIR_HOST_PID=$!
    fi
fi
# Pass the startup code to the XCTest runner, not the application. This is
# read from the real host log; there is no fixed code or app-side bypass.
RUNFILE=$(PYTHONPATH="$ROOT/scripts" python3 - "$PRODUCTS" "$PAIR_HOST_LOG" "$NEED_STREAM" "$ROOT/build/ios-ui-host-$STAMP.log" "$NEED_PAIRING" <<'PYRUN'
import os,pathlib,re,sys,time
from ios_test_run import make_run
env={}
if os.environ.get('EM_DECK_HOST'):
    env['EM_DECK_HOST']=os.environ['EM_DECK_HOST']
    if os.environ.get('EM_PAIRING_CODE'): env['EM_PAIRING_CODE']=os.environ['EM_PAIRING_CODE']
for key in ['EM_INPUT_WIDTH','EM_INPUT_HEIGHT']:
    if os.environ.get(key): env[key]=os.environ[key]
if os.environ.get('EM_LIFECYCLE_DIR'): env['EM_LIFECYCLE_DIR']=os.environ['EM_LIFECYCLE_DIR']
if sys.argv[3]=='1':
    env['EM_INPUT_HOST_LOG']=os.environ.get('EM_INPUT_HOST_LOG', sys.argv[4])
    env['EM_INPUT_HOST']=os.environ.get('EM_INPUT_HOST','127.0.0.1:19875')
if sys.argv[5]=='1':
    code=os.environ.get('EM_PAIRING_CODE')
    # A GitHub Mac that stood still took longer than ten seconds to start the program.
    deadline=time.monotonic()+60
    while not code and time.monotonic()<deadline:
        text=pathlib.Path(sys.argv[2]).read_text(errors='replace') if pathlib.Path(sys.argv[2]).exists() else ''
        text=re.sub(r'\x1b\[[0-9;]*m','',text)
        match=re.search(r'pairing_code=(\d{6})',text)
        if match: code=match[1]
        else: time.sleep(.1)
    if not code: sys.exit('No pairing code in the host log')
    if os.environ.get('EM_PAIRING_CODE'):
        env['EM_PAIRING_CODE']=code
    else:
        # Our own PC rotates its code. Reread it in the test on a retry.
        env['EM_PAIRING_HOST_LOG']=sys.argv[2]
    env.update(EM_PAIRING_HOST=os.environ.get('EM_PAIRING_HOST','127.0.0.1:19878'),
               EM_PRIVATE=os.environ.get('EM_PRIVATE','0'))
print(make_run(sys.argv[1], env, screenshots=os.environ.get("GITHUB_ACTIONS") == "true"))
PYRUN
)
# GitHub's machines stand still for seconds now and then, and another test runs
# into its time limit each time. There a test that failed gets one more try,
# and the run names it. A real fault fails twice.
again=()
if [ "${GITHUB_ACTIONS:-}" = true ]; then again=(-retry-tests-on-failure -test-iterations 2); fi
run_ios_tests() {
    status=0
    xcodebuild test-without-building -xctestrun "$RUNFILE" \
        -destination "platform=iOS Simulator,id=$UDID" -parallel-testing-enabled NO \
        -resultBundlePath "$RESULT" ${again[@]+"${again[@]}"} \
        "$@" >> "$LOG" 2>&1 || status=$?
}
run_ios_tests "$@"
# XCTest can abort while loading the UI runner, before it has a test to
# retry. Keep the crash report and give that launch one more try on CI.
# Never replay a suite that started, even if a later runner stalls.
if [ "${GITHUB_ACTIONS:-}" = true ] && [ "$status" = 65 ] &&
    grep -Fq 'operation never finished bootstrapping' "$LOG" &&
    grep -Fq 'EternalMonitorUITests-Runner at -[XCTWaiter(StallHandling) handleStalledWait:]' "$LOG" &&
    ! grep -Eiq 'Test (Case|Suite) |Executed [1-9][0-9]* tests?' "$LOG" &&
    [ ! -e "${RESULT%.xcresult}-bootstrap.xcresult" ] && [ ! -e "${LOG%.log}-bootstrap.log" ]; then
    echo "::warning::XCTest stalled before the first test. Retrying the UI runner once."
    mv "$LOG" "${LOG%.log}-bootstrap.log"
    if [ -d "$RESULT" ]; then mv "$RESULT" "${RESULT%.xcresult}-bootstrap.xcresult"; fi
    run_ios_tests "$@"
fi
if ! python3 - "$LOG" <<'PYCOUNT'
import pathlib,re,sys
text=pathlib.Path(sys.argv[1]).read_text(errors='replace')
if not re.search(r'Executed [1-9][0-9]* tests?\b', text):
    sys.exit('No tests executed; an empty selection is not a successful run')
PYCOUNT
then status=1; fi
if [ -d "$RESULT" ]; then
    xcrun xcresulttool export attachments --path "$RESULT" --output-path "$SHOTS" || status=1
    python3 - "$ROOT/scripts/pixels.sh" "$SHOTS" <<'PY' || status=1
import json,pathlib,subprocess,sys
shots=pathlib.Path(sys.argv[2])
paths=sorted(shots.glob('*.png'))
# The tablet test deliberately turns every pixel off. Check that exact
# attachment for black, keeping the ordinary UI check for all other shots.
blank=set()
# The PC's own picture with words or the reconnecting card on it: hardly any
# accent of ours is there.
plain=set()
# A compact Stop and status dot are tiny on an iPad. Measure the two
# control screenshots separately from the desktop behind them.
red={}
compact=set()
camera_pairs={
    'CameraScreenTests/testCameraStopLeavesTheMicrophoneAlone()': {'microphone-camera-both'},
    'CameraScreenTests/testATapStartsTheCameraAndStopEndsIt()': {'camera-sideways'},
    'CameraScreenTests/testAnotherProgramAsksWhileTheCameraIsOn()': {'camera-over-other-stays','camera-other-stays'},
}
camera_seen=set()
stop_seen=set()
# The unselected Pencil menu is white on charcoal over the PC's picture.
pencil=set()
# Neutral notices have no lime accent. Require a second, tight screenshot
# of the notice, so bright elements elsewhere cannot stand in for its text.
notices={
    'DisplayStateTests/testAWeakWiFiIsNamedOverThePictureAndNotOverThePanel()': 'weak-wifi',
    'DisplayStateTests/testALockedPCSaysSoOverTheHeldPicture()': 'pc-locked',
    'DisplayStateTests/testAPCWithNoDisplaySaysSoOverTheHeldPicture()': 'pc-no-display',
}
notice_crops=set()
if (shots/'manifest.json').is_file():
    for test in json.loads((shots/'manifest.json').read_text()):
        notice=notices.get(test.get('testIdentifier'))
        seen=set()
        for attachment in test.get('attachments', []):
            shot=(test.get('testIdentifier'), attachment.get('suggestedHumanReadableName', '').split('_')[0])
            # Nobody touched the deck for a while.
            if shot in [('DeckScreenTests/testTheFirstTouchInTheDarkOnlyWakesIt()', 'deck-dark'),
                        ('DeckScreenTests/testTheFirstTouchPressesAButtonWhileTheComputerIsThere()', 'deck-darker')]:
                plain.add(attachment['exportedFileName'])
            # The camera failure is a text notice, alone or over a held frame.
            if shot in [('CameraScreenTests/testACameraWithoutAPictureSaysSo()', 'camera-dark-no-picture'),
                        ('CameraScreenTests/testACameraWithoutAPictureSaysSo()', 'camera-over-dark-no-picture')]:
                plain.add(attachment['exportedFileName'])
            # The same: the switch is off, so it has no color.
            if shot == ('ControlPanelTests/testTheSoundRowFitsEveryLanguage()', 'sound-on-both-largest'):
                plain.add(attachment['exportedFileName'])
            # Between monitors none of the four sides is selected. The next
            # attachment checks the selected button itself for the accent.
            if shot == ('ControlPanelTests/testAnIPadBetweenTwoMonitors()', 'between-position'):
                plain.add(attachment['exportedFileName'])
            # Evidence of a simulator that got stuck while opening, on whatever
            # screen that happened.
            if shot[1].endswith('never-finished-opening'):
                plain.add(attachment['exportedFileName'])
            # The bar over the picture is hidden, and the words about it have just gone.
            if shot == ('ControlPanelTests/testAHiddenBarSaysTheWayBackAndAlwaysOpens()', 'bar-hidden'):
                plain.add(attachment['exportedFileName'])
            # The short tour has just gone.
            if shot in [('TourTests/testSkipIsThereFromTheFirstMoment()', 'skipped'),
                        ('TourTests/testWhatWentWrongIsSaidInsteadOfTheTour()', 'refused, closed')]:
                plain.add(attachment['exportedFileName'])
            if shot[0] == 'QuickMenuUITests/testOverThePictureToo()' and shot[1] in (
                    'quick-menu-mac', 'quick-menu-second', 'quick-menu-mirror'):
                pencil.add(attachment['exportedFileName'])
            # A full 13-inch iPad can be more than 98% non-red with a
            # perfectly visible Stop button. Check its own bounds instead.
            for name in camera_pairs.get(shot[0], ()):
                if shot[1]==name:
                    camera_seen.add(name)
                    plain.add(attachment['exportedFileName'])
                elif shot[1]==name+'-stop':
                    stop_seen.add(name)
                    red[attachment['exportedFileName']]=0.2
            if shot[0] == 'CameraScreenTests/testNotNowLeavesTheScreenAsItWas()':
                if shot[1] == 'camera-over-the-screen':
                    plain.add(attachment['exportedFileName'])
                    compact.add(shot[1])
                if shot[1] in ('camera-compact-status', 'camera-compact-stop'):
                    compact.add(shot[1])
                    red[attachment['exportedFileName']]=0.001 if shot[1]=='camera-compact-status' else 0.2
            if shot == ('DisplayStateTests/testTabletAreaBlankAndReturn()', 'tablet-blank'):
                blank.add(attachment['exportedFileName'])
            if shot == ('StreamLifecycleTests/testHostRestart()', 'signal-lost'):
                plain.add(attachment['exportedFileName'])
            if notice and shot[1] in (notice, notice+'-notice'):
                name=attachment['exportedFileName']
                if not (shots/name).is_file():
                    sys.exit('FAIL: no image for '+shot[1])
                seen.add(shot[1])
                (plain if shot[1]==notice else notice_crops).add(name)
        if notice and seen!={notice,notice+'-notice'}:
            sys.exit('FAIL: missing picture or notice for '+notice)
if compact and len(compact) != 3:
    sys.exit('FAIL: incomplete compact camera screenshots')
if camera_seen != stop_seen:
    sys.exit(f'FAIL: missing camera screen or Stop screenshot for {sorted(camera_seen ^ stop_seen)}')
for path in paths:
    print(path, flush=True)
    check=[] if path.name in blank | plain | red.keys() | notice_crops | pencil else ['--assert-ui']
    result=subprocess.run([sys.argv[1],str(path),*check],text=True,capture_output=True)
    path.with_suffix('.pixels.json').write_text(result.stdout)
    if result.returncode:
        sys.exit(result.stderr)
    # The handle stays, and iOS 17 shows its own bar a little longer after a tap.
    if path.name in blank and json.loads(result.stdout)['mean_luminance'] > 0.2:
        sys.exit('FAIL: the blank tablet surface should be black')
    if path.name in plain and json.loads(result.stdout)['mean_luminance'] < 2:
        sys.exit('FAIL: the picture under the words is black')
    if path.name in pencil:
        metrics=json.loads(result.stdout)
        if metrics['mean_luminance'] < 2 or not 0.00025 < metrics['white_fraction'] < 0.1:
            sys.exit('FAIL: expected white Pencil menu labels over the test picture')
    if path.name in notice_crops and not 0.01 <= json.loads(result.stdout)['bright_fraction'] <= 0.45:
        sys.exit('FAIL: the notice needs light text on a dark background')
    if path.name in red and json.loads(result.stdout)['red_fraction'] < red[path.name]:
        sys.exit(f'FAIL: missing camera red in {path.name}')
PY
fi
# A unit run can print more than a thousand attachment export messages.
# Keep the test summary and any failed cases visible at the end of the job.
tail -60 "$LOG"
if [ ${#again[@]} -gt 0 ]; then
    python3 "$ROOT/scripts/ios_second_tries.py" "$LOG"
fi
echo "Result bundle: $RESULT"
echo "Screenshots: $SHOTS"
exit "$status"
