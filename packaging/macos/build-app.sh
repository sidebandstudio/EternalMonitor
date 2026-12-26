#!/bin/zsh
# Builds target/macos/EternalMonitor.app: the release host for macOS 14 and
# newer with its own FFmpeg libraries (build-ffmpeg.sh) in Contents/Frameworks,
# then signed and checked by sign-app.sh.
#
#   packaging/macos/build-app.sh             build and sign for development
#   packaging/macos/build-app.sh --no-sign   only build
set -euo pipefail
here=${0:A:h}
root=${here:h:h}
target=${CARGO_TARGET_DIR:-$root/target}
target=${target:A}
out=$target/macos
app=$out/EternalMonitor.app
exe=$app/Contents/MacOS/EternalMonitor

# A local build never uploads diagnostics.
unset ETERNAL_DIAGNOSTICS_ENDPOINT ETERNAL_DIAGNOSTICS_INGEST_KEY FFMPEG_DIR
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/host/Cargo.toml" | head -1)
[[ -n $version ]] || { echo "build-app.sh: no version in host/Cargo.toml" >&2; exit 1; }

libraries=$("$here/build-ffmpeg.sh" "$out/ffmpeg")
unset PKG_CONFIG_PATH
export PKG_CONFIG_LIBDIR=$libraries/ffmpeg/eternalmonitor/lib/pkgconfig

# Messages about errors name source files: from here, not from this Mac's
# folders. A build folder of its own, because cargo builds everything again
# when its flags change.
folders=("$target=target" "$root=." "${CARGO_HOME:-$HOME/.cargo}=cargo" "$(rustc --print sysroot)=rust")
export MACOSX_DEPLOYMENT_TARGET=14.0
export RUSTFLAGS="${(j: :)${(@)folders/#/--remap-path-prefix=}}"
export CFLAGS="${(j: :)${(@)folders/#/-ffile-prefix-map=}}"
# Only the host: a workspace build would unify ffmpeg-next's features across
# crates, which could bring avdevice and avfilter back, and neither is built.
cargo build --release --locked -p eternal-host --manifest-path "$root/Cargo.toml" --target-dir "$out/cargo"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$out/cargo/release/eternal-host" "$exe"
# Each library under the name it is linked by, such as libavcodec.61.dylib.
cp "$libraries"/ffmpeg/eternalmonitor/lib/lib*.<->.dylib(@) "$app/Contents/Frameworks/"
install_name_tool -add_rpath @executable_path/../Frameworks "$exe"
python3 -I "$here/scripts/licences.py" "$root" "$libraries/licences" "$app/Contents/Resources/Licences.txt"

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

sed "s/@VERSION@/$version/g; s/@NUMBERS@/${version%%-*}/g" "$here/Info.plist.in" > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
"$here/verify-app.sh" --unsigned "$app"

if [[ ${1:-} == --no-sign ]]; then
  echo "built $app ($version), not signed: run sign-app.sh on it"
  exit 0
fi
"$here/sign-app.sh" "$app"
echo "built $app ($version)"
