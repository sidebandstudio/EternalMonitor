#!/usr/bin/env bash
# Run cargo with FFmpeg 7.1, including on rolling distros that have moved on.
# Only the local build under target/ is changed.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux ]] || { echo "Run this on Linux." >&2; exit 1; }
# FFmpeg 7's Rust bindings use bindgen 0.70, which misreads forward
# declarations with libclang 22. Prefer a compatible side-by-side install
# on Debian/Ubuntu and Arch. Respect an explicit toolchain.
if [[ -z ${LIBCLANG_PATH:-} && -z ${CLANG_PATH:-} && -z ${LLVM_CONFIG_PATH:-} ]]; then
    for llvm in /usr/lib/llvm{-,}{21,20,19,18}; do
        [[ -f "$llvm/lib/libclang.so" ]] || continue
        export LIBCLANG_PATH="$llvm/lib"
        if [[ -x "$llvm/bin/clang" ]]; then
            export CLANG_PATH="$llvm/bin/clang"
        fi
        break
    done
fi
unset ETERNAL_LINUX_FFMPEG
if [[ -n ${FFMPEG_DIR:-} ]] || [[ $(pkg-config --modversion libavcodec 2>/dev/null) == 61.19.* ]]; then
    exec cargo "$@"
fi

version=7.1.6
prefix="$PWD/target/ffmpeg-$version"
extra=()
if pkg-config --exists x265; then
    prefix+="-hevc"
    extra+=(--enable-libx265 --enable-encoder=libx265 --enable-decoder=hevc --enable-parser=hevc)
fi
# Enable the hardware paths for which development headers are present.
# Do not require a driver (packages are often built on a different host).
if [[ ${ETERNAL_FFMPEG_SOFTWARE_ONLY:-0} != 1 ]]; then
    if pkg-config --exists 'ffnvcodec >= 11.1.5.3'; then
        prefix+="-nv"
        extra+=(--enable-ffnvcodec --enable-nvenc "--enable-encoder=h264_nvenc,hevc_nvenc")
    fi
    if pkg-config --exists libva-drm libdrm; then
        prefix+="-va"
        extra+=(--enable-vaapi --enable-libdrm "--enable-encoder=h264_vaapi,hevc_vaapi")
        if pkg-config --exists 'vpl >= 2.6'; then
            prefix+="-vpl"
            extra+=(--enable-libvpl "--enable-encoder=h264_qsv,hevc_qsv")
        fi
    fi
    if [[ -r /usr/include/AMF/core/Version.h ]]; then
        prefix+="-amf"
        extra+=(--enable-amf "--enable-encoder=h264_amf,hevc_amf")
    fi
fi
if [[ ! -f "$prefix/.installed" ]]; then
    pkg-config --exists x264 opus || { echo "Install the x264 and Opus development packages first." >&2; exit 1; }
    mkdir -p target
    source_dir=$(mktemp -d "$PWD/target/ffmpeg-build.XXXXXX")
    trap 'rm -rf "$source_dir"' EXIT
    (
        cd "$source_dir"
        curl -fsSL --retry 3 -o ffmpeg.tar.xz "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
        echo "d1406dea139dba8b99409d78222272fe25fe30cc5dad7e11c70874f45e4ed17f  ffmpeg.tar.xz" | sha256sum -c -
        tar xf ffmpeg.tar.xz --strip-components=1
        ./configure --prefix="$prefix" --disable-static --enable-shared --disable-programs \
            --disable-doc --disable-debug --disable-autodetect --disable-network \
            --disable-everything --enable-gpl --enable-libx264 --enable-libopus \
            --enable-encoder=libx264,libopus,mpeg4 --enable-decoder=h264,opus,mpeg4 --enable-parser=h264 "${extra[@]}"
        make -j"${CARGO_BUILD_JOBS:-$(nproc)}"
        make install
        touch "$prefix/.installed"
    ) >&2
    rm -rf "$source_dir"
    trap - EXIT
fi
export ETERNAL_LINUX_FFMPEG="${prefix##*/}"
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export LD_LIBRARY_PATH="$prefix/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec cargo "$@"
