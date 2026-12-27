#!/bin/zsh
# Signs an app that build-app.sh built, here or on another Mac, with the
# hardened runtime, then checks it with verify-app.sh.
#
#   packaging/macos/sign-app.sh APP             for development
#   packaging/macos/sign-app.sh --release APP   for other Macs: with the
#       "Developer ID Application" certificate EM_SIGN_IDENTITY names, and a
#       secure timestamp from Apple. Also signs a .dmg.
#
# Signing runs in the logged-in GUI session (scripts/gui-run.sh), the only
# session where codesign finds the dev identity; see README.md. The bundle ID
# and identity stay fixed so Screen Recording and Local Network grants survive
# rebuilds. EM_SIGN_IDENTITY is a certificate's SHA-1 or name, EM_SIGN_KEYCHAIN
# the keychain it is in and EM_SIGN_PASSWORD_FILE the file with that keychain's
# password. They and EM_SIGN_TIMEOUT override the defaults.
#
# EM_PROVISIONING_PROFILE is the Developer ID profile for the bundle ID, for
# --release only. The app then carries it and may use the Keychain, which a
# private connection needs. Without one the app says that it can't make any.
set -euo pipefail
here=${0:A:h}
release=()
timestamp=--timestamp=none
if [[ ${1:-} == --release ]]; then
  : ${EM_SIGN_IDENTITY:?names the Developer ID Application certificate}
  release=(--release) timestamp=--timestamp
  shift
fi
app=${1:?usage: sign-app.sh [--release] APP}
app=${app:A}
entitlements=$here/EternalMonitor.entitlements
if [[ $app != *.dmg ]]; then
  profile=$app/Contents/embedded.provisionprofile
  rm -f "$profile"
  if [[ -n ${EM_PROVISIONING_PROFILE:-} ]]; then
    # Every user of a Mac has to be able to read it, or the app only opens for
    # the one who installed it.
    install -m 644 "$EM_PROVISIONING_PROFILE" "$profile"
    entitlements=$here/Keychain.entitlements
  fi
fi
bundle_id=com.sidebandstudio.eternalmonitor.machost
identity=${EM_SIGN_IDENTITY:-035589F28BE7EE106A491FE7E8A544A667FE92BF} # Apple Development: Created via API (4Z7KFJ8DWZ)
keychain=${EM_SIGN_KEYCHAIN:-$HOME/Library/Keychains/em-mac-dev.keychain-db}
password_file=${EM_SIGN_PASSWORD_FILE:-$HOME/private_keys/eternalmonitor-mac-dev/keychain-password.txt}
unlock=${here:h:h}/target/macos/tools/em-keychain-unlock

if [[ ! -x $unlock || $here/scripts/keychain-unlock.c -nt $unlock ]]; then
  mkdir -p "${unlock:h}"
  clang -O2 -Wall -mmacosx-version-min=14.0 -framework Security -framework CoreFoundation \
    -o "$unlock" "$here/scripts/keychain-unlock.c"
fi
relock() {
  "$here/scripts/gui-run.sh" --timeout 30 -- /usr/bin/security lock-keychain "$keychain" >/dev/null 2>&1 ||
    echo "sign-app.sh: could not confirm $keychain is locked again" >&2
}
trap relock EXIT
trap 'exit 130' INT TERM HUP
"$here/scripts/gui-run.sh" --timeout "${EM_SIGN_TIMEOUT:-300}" -- "$here/scripts/sign-in-session.sh" \
  "$unlock" "$keychain" "$password_file" "$identity" "$app" "$bundle_id" "$entitlements" "$timestamp"

[[ $app == *.dmg ]] || "$here/verify-app.sh" $release "$app"
