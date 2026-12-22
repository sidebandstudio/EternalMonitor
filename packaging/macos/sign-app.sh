#!/bin/zsh
# Dev-signs an app that build-app.sh built, here or on another Mac, with the
# hardened runtime, then checks it with verify-app.sh.
#
#   packaging/macos/sign-app.sh APP
#
# Signing runs in the logged-in GUI session (scripts/gui-run.sh), the only
# session where codesign finds the dev identity; see README.md. The bundle ID
# and identity stay fixed so Screen Recording and Local Network grants survive
# rebuilds. EM_SIGN_KEYCHAIN, EM_SIGN_PASSWORD_FILE, EM_SIGN_IDENTITY and
# EM_SIGN_TIMEOUT override the defaults.
set -euo pipefail
here=${0:A:h}
app=${1:?usage: sign-app.sh APP}
app=${app:A}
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
  "$unlock" "$keychain" "$password_file" "$identity" "$app" "$bundle_id" "$here/EternalMonitor.entitlements"

"$here/verify-app.sh" "$app"
