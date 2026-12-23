#!/bin/zsh
# Builds the FFmpeg libraries the Mac app brings along, for macOS 14 and
# newer: VideoToolbox and Opus encoding, scaling and resampling, nothing else.
# LGPL 2.1 or later, without FFmpeg's GPL parts, x264 or x265. Opus (BSD) is
# inside libavcodec.
#
#   packaging/macos/build-ffmpeg.sh OUT [FFMPEG_CONFIGURE_OPTION...]
#
# Prints the folder with the finished build: OUT/<key>, where the key stands for this
# script and its options, so nothing is built twice. No library names a folder
# of the Mac it was built on.
set -euo pipefail
ffmpeg=7.1.6
ffmpeg_sha256=d1406dea139dba8b99409d78222272fe25fe30cc5dad7e11c70874f45e4ed17f
opus=1.6.1
opus_sha256=6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1
min_macos=14.0
nowhere=/eternalmonitor

key=$({ cat "${0:A}"; print -l -- "${@:2}" } | shasum -a 256 | cut -c1-12)
mkdir -p "$1"
out=${1:A}/$key
if [[ -e $out/done ]]; then
  echo "$out"
  exit 0
fi
mkdir -p "$out/src"
cd "$out/src"
log=$out/build.log
trap 'echo "build-ffmpeg.sh failed; see $log" >&2' ERR
fetch() { # URL SHA256
  curl -fsSL -o "${1:t}" "$1"
  echo "$2  ${1:t}" | shasum -a 256 -c - >> "$log"
  tar -xf "${1:t}"
}
fetch https://ffmpeg.org/releases/ffmpeg-$ffmpeg.tar.xz $ffmpeg_sha256
fetch https://downloads.xiph.org/releases/opus/opus-$opus.tar.gz $opus_sha256

# Something newer than macOS 14 is an error, also while configure looks for
# what there is.
flags="-mmacosx-version-min=$min_macos -Werror=partial-availability"
jobs=$(sysctl -n hw.perflevel0.logicalcpu)
# Installs under $2, and says so in the pkg-config files.
finish() { # DESTDIR
  make -j$jobs
  make install DESTDIR="$1"
  sed -i '' "s|$nowhere|$1$nowhere|g" "$1$nowhere"/lib/pkgconfig/*.pc
}
{
  cd "$out/src/opus-$opus"
  ./configure --prefix=$nowhere --disable-shared --with-pic --disable-doc \
    --disable-extra-programs CFLAGS="-O3 $flags"
  finish "$out/opus"

  cd "$out/src/ffmpeg-$ffmpeg"
  PKG_CONFIG_LIBDIR=$out/opus$nowhere/lib/pkgconfig ./configure \
    --prefix=$nowhere --install-name-dir=@rpath \
    --enable-shared --disable-static --disable-programs --disable-doc --disable-debug \
    --disable-autodetect --disable-network --disable-avdevice --disable-avfilter \
    --disable-everything --enable-videotoolbox --enable-libopus \
    --enable-encoder=h264_videotoolbox,hevc_videotoolbox,libopus \
    --extra-cflags="$flags" --extra-ldflags="-mmacosx-version-min=$min_macos" "${@:2}"
  finish "$out/ffmpeg"
} >> "$log" 2>&1

mkdir -p "$out/licences"
cp "$out/src/ffmpeg-$ffmpeg/COPYING.LGPLv2.1" "$out/licences/FFmpeg $ffmpeg.txt"
cp "$out/src/opus-$opus/COPYING" "$out/licences/Opus $opus.txt"
touch "$out/done"
echo "$out"
