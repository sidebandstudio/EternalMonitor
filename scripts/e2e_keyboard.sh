#!/usr/bin/env bash
# Exercise the visible keyboard and assert the host's deduplicated injections.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
OUT="${EM_OUTPUT_DIR:-$ROOT/build/e2e/keyboard}"
SCENARIO="${EM_SCENARIO:-keyboard}"
STAMP="$(date +%Y%m%d-%H%M%S)"
STARTED=$SECONDS
mkdir -p "$OUT"
rm -f "$OUT/result.json" "$OUT/tests.json" "$OUT/tests.log" "$OUT/host.log" \
    "$OUT/keyboard-relay.png" "$OUT/keyboard-dismissed.png" \
    "$OUT/keyboard-relay-pixels.log" "$OUT/keyboard-dismissed-pixels.log"
status=0
EM_TEST_STAMP="$STAMP" "$ROOT/scripts/test_ios.sh" \
    -only-testing:EternalMonitorUITests/KeyboardRelayTests/testKeyboardRelay > "$OUT/ui-run.log" 2>&1 || status=$?
TEST_ROOT="${EM_UI_EVIDENCE_DIR:-$ROOT/build}"
RESULT="$TEST_ROOT/ios-tests-$STAMP.xcresult"
SHOTS="$TEST_ROOT/screenshots/ui-$STAMP"
[ ! -f "$TEST_ROOT/ios-tests-$STAMP.log" ] || cp "$TEST_ROOT/ios-tests-$STAMP.log" "$OUT/tests.log"
[ ! -f "$ROOT/build/ios-ui-host-$STAMP.log" ] || cp "$ROOT/build/ios-ui-host-$STAMP.log" "$OUT/host.log"
if [ -d "$RESULT" ]; then
    xcrun xcresulttool get test-results summary --path "$RESULT" --format json > "$OUT/tests.json" || status=1
fi
python3 - "$ROOT" "$OUT" "$SHOTS" "$SCENARIO" "$status" "$((SECONDS-STARTED))" <<'PY'
import json,pathlib,re,shutil,subprocess,sys
root,out,shots=map(pathlib.Path,sys.argv[1:4])
errors=[]
if sys.argv[5]!='0': errors.append('Keyboard UI test failed; see ui-run.log')
summary=json.loads((out/'tests.json').read_text()) if (out/'tests.json').exists() else {}
if summary.get('passedTests',0)!=1 or summary.get('failedTests',0)!=0:
    errors.append('Expected one passing keyboard test')
manifest=json.loads((shots/'manifest.json').read_text()) if (shots/'manifest.json').exists() else []
for name in ['keyboard-relay','keyboard-dismissed']:
    found=False
    for test in manifest:
        for item in test.get('attachments',[]):
            if item.get('suggestedHumanReadableName','').startswith(name+'_') and item['exportedFileName'].endswith('.png'):
                shutil.copy2(shots/item['exportedFileName'],out/(name+'.png')); found=True
    if not found: errors.append('Missing screenshot: '+name)
    else:
        result=subprocess.run([str(root/'scripts/pixels.sh'),str(out/(name+'.png')),'--assert-pattern'],capture_output=True,text=True)
        (out/(name+'-pixels.log')).write_text(result.stdout+result.stderr)
        if result.returncode: errors.append('Pixel assertion failed: '+name)
# The test starts again in a fresh app when the signal is lost (see
# KeyboardRelayTests). It names the clean run and where its commands began;
# a lost run's screenshots are named lost-signal-run<n>-..., so they never
# match above. A lost run can still release its held keys late, so after a
# retry key releases before the clean run's first command are dropped.
run,start=1,0
for test in manifest:
    for item in test.get('attachments',[]):
        if item.get('suggestedHumanReadableName','').startswith('keyboard-clean-run_'):
            fields=dict(f.split('=',1) for f in (shots/item['exportedFileName']).read_text().split())
            run,start=int(fields['run']),int(fields['offset'])
retries=run-1
log=(out/'host.log').read_bytes()[start:].decode(errors='replace') if (out/'host.log').exists() else ''
log=re.sub(r'\x1b\[[0-9;]*m','',log)
commands=re.findall(r'Input injection command=(.+)',log)
late=0
while retries and late<len(commands) and commands[late].startswith('KeyUp '): late+=1
late_releases,commands=commands[:late],commands[late:]
expected=['Unicode(72)','Unicode(105)','Unicode(33)',
    'KeyDown { scan: 28, extended: false }','KeyUp { scan: 28, extended: false }',
    'KeyDown { scan: 29, extended: false }','KeyDown { scan: 75, extended: true }',
    'KeyUp { scan: 75, extended: true }','KeyUp { scan: 29, extended: false }']
if commands!=expected: errors.append('Unexpected injection sequence: '+repr(commands))
activity=(out/'tests.log').read_text(errors='replace') if (out/'tests.log').exists() else ''
dismissals=re.findall(r'^Keyboard dismissal: (.+)$',activity,re.M)
report=dict(scenario=sys.argv[4],status='FAIL' if errors else 'PASS',elapsed=int(sys.argv[6]),
    dismissal=dismissals[-1] if dismissals else None,
    tests_passed=summary.get('passedTests',0),retries=retries,late_releases=late_releases,
    screenshot=str(out/'keyboard-relay.png'),commands=commands,errors=errors)
(out/'result.json').write_text(json.dumps(report,indent=2)+'\n')
if retries:
    print(f'::warning title=keyboard row retried::KeyboardRelayTests lost the signal and passed on run {run} after {retries} lost run(s); {len(late_releases)} late key release(s) dropped')
if errors: sys.exit('; '.join(errors))
print('PASS: Hi! and Enter, Ctrl+Left, duplicate suppression and keyboard dismissal')
print('Evidence: '+str(out))
PY
