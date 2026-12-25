#!/usr/bin/env bash
# Put Homebrew's ffmpeg@7 on a GitHub Mac, from an archive of its packages if
# there is one.
#
#   ci_ffmpeg.sh ARCHIVE [--keep]    --keep writes the archive if there is none
set -euo pipefail
ARCHIVE="$1"
BREW="$(brew --prefix)"
FFMPEG="$BREW/opt/ffmpeg@7"

runs() { "$FFMPEG/bin/ffmpeg" -hide_banner -version > /dev/null 2>&1; }

if [ -f "$ARCHIVE" ]; then
    # The runner's own copy of a package stays.
    tar -xkf "$ARCHIVE" -C "$BREW" || true
    if runs; then
        echo "ffmpeg@7 from the kept packages"
    else
        echo "::warning::The kept packages of ffmpeg@7 do not run here"
        # Homebrew takes a package that is there for installed.
        rm -rf "$BREW/Cellar/ffmpeg@7" "$FFMPEG"
    fi
fi
if ! runs; then
    HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_INSTALLED_DEPENDENTS_CHECK=1 \
        brew install ffmpeg@7 pkgconf
fi
if [ "${2:-}" = --keep ] && [ ! -f "$ARCHIVE" ]; then
    parts=()
    while read -r package; do
        # The link that programs load it through, and the package itself.
        parts+=("opt/$package" "Cellar/$package")
    done < <(echo ffmpeg@7; brew deps --installed ffmpeg@7)
    tar -cf "$ARCHIVE" -C "$BREW" "${parts[@]}"
fi
command -v pkgconf > /dev/null || brew install pkgconf
echo "PKG_CONFIG_PATH=$FFMPEG/lib/pkgconfig" >> "${GITHUB_ENV:-/dev/null}"
