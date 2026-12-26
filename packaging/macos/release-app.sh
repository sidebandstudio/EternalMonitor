#!/bin/zsh
# Makes the disk image that is given to other people from an app build-app.sh
# built, here or on another Mac: signs the app with the Developer ID, has Apple
# check it, packs it, and does the same with the image. Both carry Apple's
# answer, so macOS opens the app without a warning, also when offline.
#
#   packaging/macos/release-app.sh APP    -> EternalMonitor-<version>.dmg beside APP
#
# EM_SIGN_IDENTITY, EM_SIGN_KEYCHAIN and EM_SIGN_PASSWORD_FILE are those of
# sign-app.sh, and so is EM_PROVISIONING_PROFILE: with it the app can make
# private connections. Apple's check needs an App Store Connect API key:
#   EM_NOTARY_KEY_FILE      the key itself, AuthKey_<ID>.p8
#   EM_NOTARY_KEY_ID        its ID
#   EM_NOTARY_ISSUER        the issuer ID of the team
# notarytool reads the key from its file: it is in no argument, output or log.
#
#   packaging/macos/release-app.sh --pack APP OUT.dmg    only pack
set -euo pipefail
# Whoever runs this may keep new files to themselves. Those in the app and the
# image are for every user of a Mac.
umask 022
here=${0:A:h}

# A disk image that opens as a window: the app, an arrow, and Applications.
# Nothing is shown on the screen while it is made.
pack() { # APP DMG
  local work=$(mktemp -d "${TMPDIR:-/tmp}/em-dmg.XXXXXX")
  mkdir "$work/files" "$work/volume"
  ditto "$1" "$work/files/EternalMonitor.app"
  ln -s /Applications "$work/files/Applications"
  # One picture for both kinds of screens.
  tiffutil -cathidpicheck "$here"/disk-window-{1,2}x.png -out "$work/files/.background.tiff" 2>/dev/null
  # The image has to be writable first: Finder's notes about the window name the picture on the volume.
  hdiutil create -quiet -volname EternalMonitor -fs HFS+ -format UDRW -srcfolder "$work/files" "$work/image.dmg"
  hdiutil attach -quiet -nobrowse -noautoopen -owners off -mountpoint "$work/volume" "$work/image.dmg"
  local ok=0
  xcrun python3 -I "$here/disk-window.py" "$work/volume" || ok=$?
  hdiutil detach -quiet "$work/volume" || { sleep 2; hdiutil detach -quiet -force "$work/volume"; }
  [[ $ok == 0 ]] || return $ok
  hdiutil convert -quiet -ov -format UDZO -imagekey zlib-level=9 "$work/image.dmg" -o "$2"
  echo "packed $2"
}

if [[ ${1:-} == --pack ]]; then
  pack "${2:A}" "${3:A}"
  exit 0
fi

app=${1:?usage: release-app.sh APP}
app=${app:A}
: ${EM_SIGN_IDENTITY:?} ${EM_NOTARY_KEY_FILE:?} ${EM_NOTARY_KEY_ID:?} ${EM_NOTARY_ISSUER:?}
[[ -r $EM_NOTARY_KEY_FILE ]] || { echo "release-app.sh: can't read EM_NOTARY_KEY_FILE" >&2; exit 1; }
xcrun -f notarytool >/dev/null
xcrun -f stapler >/dev/null
version=$(plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")
dmg=${app:h}/EternalMonitor-$version.dmg

# Sends FILE to Apple, waits for the answer and attaches it to TARGET.
notarize() { # FILE TARGET
  local key=(--key "$EM_NOTARY_KEY_FILE" --key-id "$EM_NOTARY_KEY_ID" --issuer "$EM_NOTARY_ISSUER")
  local answer=$work/answer.json id state
  echo "waiting for Apple to check ${1:t}"
  xcrun notarytool submit "$1" "${key[@]}" --wait --timeout 1h --output-format json > "$answer" || true
  id=$(plutil -extract id raw -o - "$answer" 2>/dev/null || true)
  state=$(plutil -extract status raw -o - "$answer" 2>/dev/null || true)
  if [[ $state != Accepted ]]; then
    echo "release-app.sh: Apple's answer for ${1:t} is ${state:-missing}, submission ${id:-unknown}" >&2
    [[ -z $id ]] || xcrun notarytool log "$id" "${key[@]}" >&2 || true
    exit 1
  fi
  echo "accepted, submission $id"
  xcrun stapler staple -q "$2"
  xcrun stapler validate -q "$2"
}

work=$(mktemp -d "${TMPDIR:-/tmp}/em-release.XXXXXX")
"$here/sign-app.sh" --release "$app"
ditto -c -k --keepParent "$app" "$work/EternalMonitor.zip"
notarize "$work/EternalMonitor.zip" "$app"
pack "$app" "$dmg"
"$here/sign-app.sh" --release "$dmg"
notarize "$dmg" "$dmg"

# What Gatekeeper says to somebody who downloaded it.
"$here/verify-app.sh" --release "$app"
spctl --assess --type execute --verbose=2 "$app"
spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
echo "ready: $dmg"
shasum -a 256 "$dmg"
