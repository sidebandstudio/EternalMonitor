#!/usr/bin/env bash
# Archive with the selected Xcode; upload only when all signing inputs exist.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
MODE=auto
# --app-store, or ETERNAL_DISTRIBUTION=AppStore, archives the build sent to
# App Review: it never mentions TestFlight (ios/EternalMonitor/Core/Distribution.swift).
DISTRIBUTION="${ETERNAL_DISTRIBUTION:-TestFlight}"
while [ "$#" != 0 ]; do
    case "$1" in
        --dry-run) MODE=dry ;;
        --app-store) DISTRIBUTION=AppStore ;;
        *) echo "Usage: $0 [--dry-run] [--app-store]" >&2; exit 2 ;;
    esac
    shift
done
case "$DISTRIBUTION" in TestFlight|AppStore) ;; *) echo "ETERNAL_DISTRIBUTION must be TestFlight or AppStore" >&2; exit 2 ;; esac
BUILD="${BUILD:-7}"
[[ "$BUILD" =~ ^[0-9]+$ ]] && [ "$BUILD" -gt 5 ] || { echo "BUILD must be an integer above 5" >&2; exit 2; }
OUT="${EM_TF_OUTPUT_DIR:-$ROOT/build/testflight}"
mkdir -p "$OUT"
rm -f "$OUT/result.json"
"$ROOT/scripts/check-versions.sh"
VERSION=$(python3 - "$ROOT/ios/project.yml" "${GITHUB_REF:-}" <<'PY'
import pathlib,re,sys
version=re.search(r'MARKETING_VERSION:\s*"([^"]+)"',pathlib.Path(sys.argv[1]).read_text())[1]
if sys.argv[2].startswith('refs/tags/'):
    tag=sys.argv[2].removeprefix('refs/tags/')
    if not re.fullmatch(r'v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?',tag) or tag[1:].split('-')[0]!=version:
        sys.exit(f'Tag {tag!r} does not match MARKETING_VERSION {version}')
print(version)
PY
)
TF_PRIVATE=""
TF_KEYCHAIN=""
TF_PROFILE=""
EXPORT_OPTIONS="$ROOT/ios/exportOptions.plist"
TF_OLD_KEYCHAINS=()
cleanup() {
    status=$?
    trap - EXIT
    if [ -n "$TF_KEYCHAIN" ]; then
        security list-keychains -d user -s "${TF_OLD_KEYCHAINS[@]}"
        security delete-keychain "$TF_KEYCHAIN" || status=1
    fi
    if [ -n "$TF_PROFILE" ]; then rm -f "$TF_PROFILE"; fi
    if [ -n "$TF_PRIVATE" ]; then rm -rf "$TF_PRIVATE"; fi
    exit "$status"
}
trap cleanup EXIT
if [ "$MODE" = auto ]; then
    if [ -z "${ASC_KEY_ID:-}${ASC_ISSUER_ID:-}${ASC_KEY_P8:-}${ASC_KEY_PATH:-}" ]; then
        MODE=dry
    else
        : "${ASC_KEY_ID:?Set ASC_KEY_ID}" "${ASC_ISSUER_ID:?Set ASC_ISSUER_ID}"
        [[ "$ASC_KEY_ID" =~ ^[A-Za-z0-9]+$ ]] || { echo "Invalid ASC_KEY_ID" >&2; exit 2; }
        MODE=upload
    fi
fi
(cd "$ROOT/ios" && xcodegen generate)
ARCHIVE_ARGS=(-project "$ROOT/ios/EternalMonitor.xcodeproj" -scheme EternalMonitor
    -configuration Release -destination 'generic/platform=iOS'
    -archivePath "$OUT/EternalMonitor.xcarchive" -derivedDataPath "$OUT/DerivedData"
    "CURRENT_PROJECT_VERSION=$BUILD" "ETERNAL_DISTRIBUTION=$DISTRIBUTION")
if [ "$MODE" = dry ]; then
    ARCHIVE_ARGS+=(CODE_SIGNING_ALLOWED=NO)
else
    : "${ETERNAL_DIAGNOSTICS_ENDPOINT:?Set the automatic diagnostics HTTPS endpoint}" "${ETERNAL_DIAGNOSTICS_INGEST_KEY:?Set the write-only diagnostics ingest credential}"
    SDK=$(xcrun --sdk iphoneos --show-sdk-version)
    # An older SDK's app doesn't fill the screens of iPhone Duo.
    [ "$(printf '27.1\n%s\n' "$SDK" | sort -V | head -1)" = 27.1 ] || { echo "Uploads require the iOS 27.1 SDK or later; select Xcode 27.1+ with DEVELOPER_DIR" >&2; exit 2; }
    TF_PRIVATE=$(mktemp -d "${TMPDIR:-/tmp}/eternal-testflight.XXXXXX")
    chmod 700 "$TF_PRIVATE"
    if [ -n "${ASC_KEY_P8:-}" ]; then
        ASC_KEY_PATH="$TF_PRIVATE/AuthKey_$ASC_KEY_ID.p8"
        python3 - "$ASC_KEY_PATH" <<'PY'
import base64,os,pathlib,sys
path=pathlib.Path(sys.argv[1]);path.write_bytes(base64.b64decode(''.join(os.environ['ASC_KEY_P8'].split()),validate=True));path.chmod(0o600)
PY
    else
        ASC_KEY_PATH="${ASC_KEY_PATH:-$HOME/private_keys/AuthKey_$ASC_KEY_ID.p8}"
    fi
    [ -f "$ASC_KEY_PATH" ] || { echo "App Store Connect private key file is missing" >&2; exit 2; }
    AUTH=(-allowProvisioningUpdates -allowProvisioningDeviceRegistration
        -authenticationKeyPath "$ASC_KEY_PATH" -authenticationKeyID "$ASC_KEY_ID"
        -authenticationKeyIssuerID "$ASC_ISSUER_ID")
    if [ -n "${IOS_DIST_P12_BASE64:-}" ]; then
        : "${IOS_DIST_P12_PASSWORD:?Set IOS_DIST_P12_PASSWORD for the fallback certificate}"
        python3 - "$TF_PRIVATE/distribution.p12" <<'PY'
import base64,os,pathlib,sys
path=pathlib.Path(sys.argv[1]);path.write_bytes(base64.b64decode(''.join(os.environ['IOS_DIST_P12_BASE64'].split()),validate=True));path.chmod(0o600)
PY
        while IFS= read -r chain; do TF_OLD_KEYCHAINS+=("$chain"); done < <(security list-keychains -d user | sed 's/^[[:space:]]*"//;s/"[[:space:]]*$//')
        TF_KEYCHAIN_PASSWORD=$(python3 -c 'import secrets;print(secrets.token_urlsafe(32))')
        TF_KEYCHAIN="$TF_PRIVATE/distribution.keychain-db"
        security create-keychain -p "$TF_KEYCHAIN_PASSWORD" "$TF_KEYCHAIN"
        security set-keychain-settings -lut 21600 "$TF_KEYCHAIN"
        security unlock-keychain -p "$TF_KEYCHAIN_PASSWORD" "$TF_KEYCHAIN"
        security import "$TF_PRIVATE/distribution.p12" -P "$IOS_DIST_P12_PASSWORD" -A -t cert -f pkcs12 -k "$TF_KEYCHAIN"
        security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$TF_KEYCHAIN_PASSWORD" "$TF_KEYCHAIN" >/dev/null
        security list-keychains -d user -s "$TF_KEYCHAIN" "${TF_OLD_KEYCHAINS[@]}"
        security find-identity -v -p codesigning "$TF_KEYCHAIN"
    fi
    if [ -n "${IOS_PROVISION_PROFILE_BASE64:-}" ]; then
        : "${IOS_DIST_P12_BASE64:?A provisioning profile requires a distribution certificate}"
        python3 - "$TF_PRIVATE/profile.mobileprovision" <<'PYPROFILE'
import base64,os,pathlib,sys
pathlib.Path(sys.argv[1]).write_bytes(base64.b64decode(''.join(os.environ['IOS_PROVISION_PROFILE_BASE64'].split()),validate=True))
PYPROFILE
        security cms -D -i "$TF_PRIVATE/profile.mobileprovision" > "$TF_PRIVATE/profile.plist"
        TF_PROFILE=$(python3 - "$TF_PRIVATE/profile.plist" "$TF_PRIVATE/profile.mobileprovision" "$EXPORT_OPTIONS" "$TF_PRIVATE/exportOptions.plist" <<'PYPROFILE'
import pathlib,plistlib,shutil,sys
profile=plistlib.loads(pathlib.Path(sys.argv[1]).read_bytes())
options=plistlib.loads(pathlib.Path(sys.argv[3]).read_bytes())
team=options['teamID']; bundle='com.eternal.monitor'
assert profile['TeamIdentifier']==[team], 'Wrong profile team'
assert profile['Entitlements']['application-identifier']==team+'.'+bundle, 'Wrong profile app'
assert not profile['Entitlements']['get-task-allow'], 'Distribution profile required'
# A unique installed filename allows cleanup without removing existing profiles.
folder=pathlib.Path.home()/'Library/Developer/Xcode/UserData/Provisioning Profiles'
folder.mkdir(parents=True,exist_ok=True)
import uuid
installed=folder/('eternal-testflight-'+str(uuid.uuid4())+'.mobileprovision')
shutil.copyfile(sys.argv[2],installed)
options.update(signingStyle='manual',signingCertificate='Apple Distribution',provisioningProfiles={bundle:profile['UUID']})
pathlib.Path(sys.argv[4]).write_bytes(plistlib.dumps(options))
print(installed)
PYPROFILE
)
        EXPORT_OPTIONS="$TF_PRIVATE/exportOptions.plist"
    fi
    if [ -n "$TF_PROFILE" ]; then
        # Sign the archive as the upload is signed. Automatic signing asks
        # Apple for a development certificate on every fresh runner, and the
        # team's certificate limit stopped the archive.
        PROFILE=$(python3 - "$TF_PRIVATE/profile.plist" <<'PY'
import plistlib,sys
profile=plistlib.loads(open(sys.argv[1],'rb').read())
print(profile['UUID'],profile['TeamIdentifier'][0])
PY
)
        PROFILE_UUID=${PROFILE% *}
        PROFILE_TEAM=${PROFILE#* }
        ARCHIVE_ARGS+=(CODE_SIGN_STYLE=Manual "CODE_SIGN_IDENTITY=Apple Distribution"
            "DEVELOPMENT_TEAM=$PROFILE_TEAM" "ETERNAL_PROFILE_SPECIFIER=$PROFILE_UUID")
    else
        ARCHIVE_ARGS+=("${AUTH[@]}")
    fi
fi
if [ -n "${ETERNAL_DIAGNOSTICS_ENDPOINT:-}" ] || [ -n "${ETERNAL_DIAGNOSTICS_INGEST_KEY:-}" ]; then
    : "${ETERNAL_DIAGNOSTICS_ENDPOINT:?Set both diagnostics build settings}" "${ETERNAL_DIAGNOSTICS_INGEST_KEY:?Set both diagnostics build settings}"
    ARCHIVE_ARGS+=("ETERNAL_DIAGNOSTICS_ENDPOINT=$ETERNAL_DIAGNOSTICS_ENDPOINT" "ETERNAL_DIAGNOSTICS_INGEST_KEY=$ETERNAL_DIAGNOSTICS_INGEST_KEY")
fi
echo "Archiving EternalMonitor $VERSION build $BUILD for $DISTRIBUTION, mode=$MODE"
xcodebuild "${ARCHIVE_ARGS[@]}" archive > "$OUT/archive.log" 2>&1 || {
    tail -70 "$OUT/archive.log"
    # A compiler's own words can be far above the end.
    grep -E '(^|: )(fatal )?error: ' "$OUT/archive.log" | sort -u || true
    exit 1
}
python3 - "$OUT/EternalMonitor.xcarchive" "$VERSION" "$BUILD" "$DISTRIBUTION" <<'PY'
import os,pathlib,plistlib,sys
app=pathlib.Path(sys.argv[1])/'Products/Applications/EternalMonitor.app'
info=plistlib.loads((app/'Info.plist').read_bytes())
assert info['CFBundleShortVersionString']==sys.argv[2], info
assert info['CFBundleVersion']==sys.argv[3], info
assert info.get('EMDistribution')==sys.argv[4], info.get('EMDistribution')
# iPhone and iPad. App Store Connect refuses an iPad app without all four
# orientations, and never lets one family go again.
assert sorted(info['UIDeviceFamily'])==[1,2], info['UIDeviceFamily']
assert len(info['UISupportedInterfaceOrientations~ipad'])==4, info['UISupportedInterfaceOrientations~ipad']
assert len(info['UISupportedInterfaceOrientations~iphone'])==3, info['UISupportedInterfaceOrientations~iphone']
assert set(info['UIRequiredDeviceCapabilities'])=={'arm64','metal'}, info['UIRequiredDeviceCapabilities']
for family in ['CFBundleIcons','CFBundleIcons~ipad']:
    assert info[family]['CFBundlePrimaryIcon']['CFBundleIconName']=='AppIcon', family
assert (app/'PrivacyInfo.xcprivacy').is_file(), 'Privacy manifest was not bundled'
if os.environ.get('ETERNAL_DIAGNOSTICS_ENDPOINT'):
    assert info.get('DiagnosticsEndpoint') == os.environ['ETERNAL_DIAGNOSTICS_ENDPOINT'], 'Diagnostics endpoint was not bundled'
    assert info.get('DiagnosticsIngestKey') == os.environ['ETERNAL_DIAGNOSTICS_INGEST_KEY'], 'Diagnostics ingest credential was not bundled'
print(f'Archive verified: {sys.argv[2]} ({sys.argv[3]})')
PY
if [ "$MODE" = upload ]; then
    xcodebuild -exportArchive -archivePath "$OUT/EternalMonitor.xcarchive" \
        -exportOptionsPlist "$EXPORT_OPTIONS" -exportPath "$OUT/export" \
        "${AUTH[@]}" > "$OUT/export.log" 2>&1 || { tail -70 "$OUT/export.log"; exit 1; }
    echo "Uploaded EternalMonitor $VERSION build $BUILD to App Store Connect"
else
    echo "Unsigned Release archive passed; upload skipped because this is a dry run"
fi
python3 - "$OUT/result.json" "$MODE" "$VERSION" "$BUILD" "$DISTRIBUTION" <<'PY'
import json,pathlib,sys
pathlib.Path(sys.argv[1]).write_text(json.dumps(dict(mode=sys.argv[2],version=sys.argv[3],build=int(sys.argv[4]),distribution=sys.argv[5],status='PASS'),indent=2)+'\n')
PY
