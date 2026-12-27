#!/bin/zsh
# Runs inside the GUI session (through gui-run.sh, from sign-app.sh): unlocks
# the dev keychain without its password in any argv or environment, signs the
# app's libraries and then the app, or a disk image, verifies, and locks the
# keychain again however this script ends.
#   sign-in-session.sh UNLOCK_HELPER KEYCHAIN PASSWORD_FILE IDENTITY APP BUNDLE_ID ENTITLEMENTS TIMESTAMP
set -euo pipefail
unlock=$1 keychain=$2 password_file=$3 identity=$4 app=$5 bundle_id=$6 entitlements=$7 timestamp=$8
trap '/usr/bin/security lock-keychain "$keychain" 2>/dev/null || true' EXIT
trap 'exit 143' TERM INT HUP
"$unlock" "$keychain" "$password_file"
sign=(codesign --force $timestamp --options runtime --keychain "$keychain" --sign "$identity")
if [[ $app == *.dmg ]]; then
  "${sign[@]}" "$app"
  codesign --verify --strict --verbose=2 "$app"
  exit 0
fi
# Inside out: every bundled library first, then the app, which seals them.
dylibs=("$app"/Contents/Frameworks/*.dylib(N))
(( ${#dylibs} == 0 )) || "${sign[@]}" "${dylibs[@]}"
"${sign[@]}" --identifier "$bundle_id" --entitlements "$entitlements" "$app"
codesign --verify --deep --strict --verbose=2 "$app"
