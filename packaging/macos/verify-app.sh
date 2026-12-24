#!/bin/zsh
# Checks a built EternalMonitor.app without running it:
#   - it brings exactly the FFmpeg libraries of build-ffmpeg.sh and links only
#     them and macOS;
#   - the Info.plist keys the host needs, and that LSMinimumSystemVersion
#     is no older than the newest minos of any Mach-O file in the app;
#   - the version: only numbers where macOS reads it, and whole beside that, the
#     same as in the program;
#   - the licences are in it, and nothing names a folder or user of the Mac it
#     was built on;
#   - every user of a Mac can read every file in it;
#   - the signature, deep and strict, and the designated requirement;
#   - the hardened runtime and team on the app and on every library;
#   - no entitlements, or with a provisioning profile those of
#     Keychain.entitlements, which the profile allows for this certificate;
#   - with --release, a Developer ID signature with a secure timestamp.
#
#   packaging/macos/verify-app.sh [--unsigned | --release] [APP]
set -euo pipefail
here=${0:A:h}
kind=
[[ ${1:-} == --(unsigned|release) ]] && { kind=${1#--}; shift; }
app=${1:-${here:h:h}/target/macos/EternalMonitor.app}
app=${app:A}
bundle_id=com.sidebandstudio.eternalmonitor.machost
team=9X79V37Q89
failures=0
fail() { echo "FAIL $*" >&2; failures=$(( failures + 1 )); }
ok() { echo "ok   $*"; }
finish() {
  (( failures == 0 )) && echo "verify-app.sh: all checks passed" || { echo "verify-app.sh: $failures failure(s)" >&2; exit 1; }
}

libraries=("$app"/Contents/Frameworks/*(N))
machos=("$app/Contents/MacOS/EternalMonitor" $libraries)
expected=(libavcodec.61.dylib libavformat.61.dylib libavutil.59.dylib libswresample.5.dylib libswscale.8.dylib)
if [[ ${libraries:t} == $expected ]]; then
  ok "the libraries of build-ffmpeg.sh: $expected"
else
  fail "Contents/Frameworks has: ${libraries:t}"
fi
for file in $machos; do
  links=(${(f)"$(otool -l "$file" | awk '/cmd LC_/ { kind = $2 } $1 == "name" && kind ~ /DYLIB/ { print $2 } $1 == "path" && kind == "LC_RPATH" { print $2 }')"})
  for link in $links; do
    case $link in
      /usr/lib/*|/System/Library/*|@executable_path/../Frameworks) ;;
      @rpath/*) [[ -f $app/Contents/Frameworks/${link:t} ]] || fail "${file:t} links $link, which isn't there" ;;
      *) fail "${file:t} links $link" ;;
    esac
  done
done
ok "${#machos} Mach-O files: links checked"
[[ -s $app/Contents/Resources/Licences.txt ]] && ok "licences" || fail "no Contents/Resources/Licences.txt"
# /opt/homebrew/bin alone is where the host looks for Claude Code on every Mac.
if named=$(find "$app" -type f -exec strings -a {} + | grep -E "/Users/[A-Za-z0-9]|/private/tmp/|/opt/homebrew/(Cellar|opt|lib|include|share|etc|var)|(^|[^[:alnum:]])$(id -un)($|[^[:alnum:]])" | sort -u | head -5); then
  fail "names a folder or user of a Mac: $named"
else
  ok "no folder or user of a Mac named"
fi

if private=$(find "$app" ! -type l ! -perm -o+r) && [[ -z $private ]]; then
  ok "every user of a Mac can read it"
else
  fail "only its owner can read: $private"
fi

plist=$app/Contents/Info.plist
for key in CFBundleIdentifier CFBundleShortVersionString LSMinimumSystemVersion NSHighResolutionCapable \
  NSScreenCaptureUsageDescription NSLocalNetworkUsageDescription; do
  value=$(plutil -extract $key raw -o - "$plist" 2>/dev/null) || { fail "Info.plist has no $key"; continue; }
  echo "     $key = $value"
done
echo "     NSBonjourServices = $(plutil -extract NSBonjourServices json -o - "$plist" 2>/dev/null)"
[[ $(plutil -extract CFBundleIdentifier raw -o - "$plist") == "$bundle_id" ]] || fail "wrong bundle ID"
numbers=$(plutil -extract CFBundleShortVersionString raw -o - "$plist")
version=$(plutil -extract CFBundleGetInfoString raw -o - "$plist" 2>/dev/null) || version=
version=${version#EternalMonitor }
if [[ $numbers == <->.<->.<-> && $numbers == ${version%%-*} && $numbers == $(plutil -extract CFBundleVersion raw -o - "$plist") ]] &&
  grep -qaF -- "$version" "$app/Contents/MacOS/EternalMonitor"; then
  ok "version $version, $numbers for macOS"
else
  fail "Info.plist says version ${numbers:-none} and \"$version\", which must be the program's"
fi
declared=$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")
needed=$("$here/scripts/min-macos.sh" "$app")
if [[ $(print -l "$declared" "$needed" | sort -V | tail -1) == "$declared" ]]; then
  ok "LSMinimumSystemVersion $declared covers every Mach-O file (newest needs $needed)"
else
  fail "LSMinimumSystemVersion is $declared, but bundled code needs macOS $needed: $("$here/scripts/min-macos.sh" --each "$app" | sort -V | tail -3 | tr '\n' ' ')"
fi
[[ $(plutil -extract NSBonjourServices json -o - "$plist") == '["_eternaldisplay._udp"]' ]] ||
  fail "NSBonjourServices does not match discovery.rs"

[[ $kind == unsigned ]] && { finish; exit 0; }

if signature=$(codesign --verify --deep --strict --verbose=2 "$app" 2>&1); then
  ok "codesign --verify --deep --strict"
else
  fail "codesign --verify --deep --strict"
fi
print -r -- "$signature" | grep -v -e '--prepared:' -e '--validated:' | sed 's/^/     /'
requirement=$(codesign -d -r- "$app" 2>&1 | sed -n 's/^designated => //p')
echo "     designated => $requirement"
[[ $requirement == *"identifier \"$bundle_id\""* && $requirement == *"anchor apple generic"* ]] ||
  fail "designated requirement does not pin $bundle_id to an Apple-issued certificate"
codesign --verify -R="identifier \"$bundle_id\" and anchor apple generic and certificate leaf[subject.OU] = \"$team\"" "$app" &&
  ok "satisfies: $bundle_id, team $team" || fail "does not satisfy $bundle_id, team $team"
entitlements=$(codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -convert json -o - - 2>/dev/null || echo '{}')
profile=$app/Contents/embedded.provisionprofile
if [[ ! -f $profile ]]; then
  [[ $entitlements == '{}' || -z $entitlements ]] && ok "no entitlements, no private connection" || fail "entitlements: $entitlements"
else
  signed=$(codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -convert xml1 -o - - || true)
  [[ $signed == "$(plutil -convert xml1 -o - "$here/Keychain.entitlements")" ]] &&
    ok "the entitlements of Keychain.entitlements" || fail "entitlements: $entitlements"
  work=$(mktemp -d "${TMPDIR:-/tmp}/em-verify.XXXXXX")
  security cms -D -i "$profile" -o "$work/profile.plist" 2>/dev/null || true
  allows() { plutil -extract "$1" raw -o - "$work/profile.plist" 2>/dev/null || true; }
  id=$(allows 'Entitlements.com\.apple\.application-identifier')
  group=$(allows Entitlements.keychain-access-groups.0)
  [[ $id == "$team.$bundle_id" && ( $group == "$id" || $group == "$team.*" ) ]] &&
    ok "the profile is for $id" || fail "the profile is for ${id:-no Mac app}, keychain access group ${group:-missing}"
  expires=$(allows ExpirationDate)
  [[ $expires > $(date -u +%Y-%m-%dT%H:%M:%SZ) ]] && ok "the profile ends $expires" || fail "the profile ended ${expires:-, or has no date}"
  codesign -d --extract-certificates="$work/certificate" "$app" 2>/dev/null
  allowed=no
  for (( i = 0; i < $(allows DeveloperCertificates); i++ )); do
    [[ $(allows DeveloperCertificates.$i) == $(base64 -i "$work/certificate0") ]] && allowed=yes
  done
  [[ $allowed == yes ]] && ok "the profile has the app's certificate" || fail "the profile doesn't have the app's certificate"
  rm -r "$work"
fi

for file in $machos; do
  details=$(codesign -dvv "$file" 2>&1)
  [[ $details == *"TeamIdentifier=$team"* ]] || fail "${file:t}: not signed by team $team"
  [[ $details == *"(runtime)"* ]] || fail "${file:t}: no hardened runtime"
  [[ $kind != release ]] && continue
  [[ $details == *"Authority=Developer ID Application: "* ]] || fail "${file:t}: not signed with a Developer ID"
  [[ $details == *"Timestamp="* ]] || fail "${file:t}: no secure timestamp"
done
ok "${#machos} Mach-O files: signatures checked"
finish
