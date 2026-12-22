#!/bin/zsh
# Builds target/macos/EternalMonitor.app: the release host, its FFmpeg dylibs
# from Homebrew in Contents/Frameworks, then signed and checked by sign-app.sh.
#
#   packaging/macos/build-app.sh             build and sign
#   packaging/macos/build-app.sh --no-sign   only build, on a Mac without the dev identity
set -euo pipefail
here=${0:A:h}
root=${here:h:h}
target=${CARGO_TARGET_DIR:-$root/target}
out=$target/macos
app=$out/EternalMonitor.app
exe=$app/Contents/MacOS/EternalMonitor
prefix=/opt/homebrew

export PKG_CONFIG_PATH=${PKG_CONFIG_PATH:-$prefix/opt/ffmpeg@7/lib/pkgconfig}
# A local build never uploads diagnostics.
unset ETERNAL_DIAGNOSTICS_ENDPOINT ETERNAL_DIAGNOSTICS_INGEST_KEY
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/host/Cargo.toml" | head -1)
[[ -n $version ]] || { echo "build-app.sh: no version in host/Cargo.toml" >&2; exit 1; }

# Only the host: a workspace build would unify ffmpeg-next's features across
# crates, which could bring avdevice and avfilter back (verify-app.sh fails
# if they are bundled).
MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release --locked -p eternal-host --manifest-path "$root/Cargo.toml"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$target/release/eternal-host" "$exe"

# The window icon, as the app icon. The source is 256 px, so the set stops there.
iconset=$(mktemp -d /tmp/em-iconset.XXXXXX)/AppIcon.iconset
mkdir -p "$iconset"
for size in 16 32 128 256; do
  sips -z $size $size "$root/host/assets/icon_256.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
done
for size in 16 32 128; do
  sips -z $(( size * 2 )) $(( size * 2 )) "$root/host/assets/icon_256.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$iconset"
rm -rf "${iconset:h}"

python3 -I "$here/scripts/bundle-dylibs.py" "$app" "$exe" "$prefix" "$app/Contents/Resources/ThirdPartyLibraries.txt"
cp "$app/Contents/Resources/ThirdPartyLibraries.txt" "$out/"

# The app can't run on a macOS older than its newest-built library needs
# (Homebrew builds for the macOS it runs on), and never below 14.
min_macos=$(print -l 14.0 "$("$here/scripts/min-macos.sh" "$app")" | sort -V | tail -1)
sed -e "s/@VERSION@/$version/g" -e "s/@MIN_MACOS@/$min_macos/g" "$here/Info.plist.in" > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"

if [[ ${1:-} == --no-sign ]]; then
  echo "built $app ($version), not signed: run sign-app.sh on it"
  exit 0
fi
"$here/sign-app.sh" "$app"
echo "built $app ($version)"
