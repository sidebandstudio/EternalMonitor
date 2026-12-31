#!/usr/bin/env bash
# Get this computer ready to build and test EternalMonitor (macOS, Linux).
#
#   scripts/setup.sh           look, ask once, install what is missing
#   scripts/setup.sh --yes     install without asking
#   scripts/setup.sh --check   only look; exits 1 if something is missing
#
# On Linux this installs the base toolchain. See LINUX.md for the desktop
# and media dependencies. On Windows, run scripts\setup.ps1.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CONFIG="$ROOT/.cargo/config.toml" # ignored by git
OS="$(uname -s)"
CHECK=0
YES=0
MISSING=()

usage() { sed -n '2,/^set -/{/^#/s/^# \{0,1\}//p;}' "$0"; }
die() { echo "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

for arg in "$@"; do
    case "$arg" in
        --check) CHECK=1 ;;
        --yes | -y) YES=1 ;;
        --help | -h) usage; exit 0 ;;
        *) echo "Unknown option: $arg" >&2; usage >&2; exit 2 ;;
    esac
done

# ---- What is there? None of these changes anything. ----

toolchain="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")"
[ -n "$toolchain" ] || die "rust-toolchain.toml names no Rust version."
# Rustup would install a missing toolchain when asked for its version.
export RUSTUP_AUTO_INSTALL=0
STARTED_WITH_CARGO=1
if ! have cargo; then
    STARTED_WITH_CARGO=0
    PATH="$PATH:${CARGO_HOME:-$HOME/.cargo}/bin"
fi

compiler_ready() {
    if [ "$OS" = Darwin ]; then xcode-select -p >/dev/null 2>&1; else have cc; fi
}
rust_ready() {
    local parts
    if have rustup; then
        parts="$(rustup component list --installed --toolchain "$toolchain" 2>/dev/null)" || return 1
        case "$parts" in *clippy*) ;; *) return 1 ;; esac
        case "$parts" in *rustfmt*) ;; *) return 1 ;; esac
    else
        have cargo-clippy && have cargo-fmt && have rustc || return 1
        case "$(rustc --version 2>/dev/null)" in "rustc $toolchain "*) ;; *) return 1 ;; esac
    fi
}
# Where cargo tells the build to look: the shell first, then our config.
pkg_config_path() {
    if [ -n "${PKG_CONFIG_PATH:-}" ]; then
        echo "$PKG_CONFIG_PATH"
    elif [ -f "$CONFIG" ]; then
        sed -n 's/^PKG_CONFIG_PATH *= *"\(.*\)"/\1/p' "$CONFIG"
    fi
}
# FFmpeg 7.1 is libavcodec 61.19.
ffmpeg_ready() {
    local version
    have pkg-config || return 1
    version="$(PKG_CONFIG_PATH="$(pkg_config_path)" pkg-config --modversion libavcodec 2>/dev/null)" || return 1
    case "$version" in 61.19.*) ;; *) return 1 ;; esac
}

look() { # <short name> <what to say> <check>
    if "$3"; then
        echo "  ok       $2"
    else
        echo "  missing  $2"
        MISSING+=("$1")
    fi
}
brew_ready() { have brew; }
pkg_config_ready() { have pkg-config; }
python_ready() { have python3; }
curl_ready() { have curl; }
look_at_everything() {
    MISSING=()
    if [ "$OS" = Darwin ]; then
        look compiler "Apple's command line tools" compiler_ready
        # Homebrew is only a way to get the next two.
        if ! pkg_config_ready || ! ffmpeg_ready; then look brew "Homebrew" brew_ready; fi
        look pkg-config "pkg-config, which finds FFmpeg" pkg_config_ready
        look ffmpeg "FFmpeg 7.1, where the build finds it" ffmpeg_ready
    else
        look compiler "A C compiler" compiler_ready
        look python "Python 3, for the scripts" python_ready
        if ! rust_ready; then look curl "curl, to download Rust" curl_ready; fi
    fi
    look rust "Rust $toolchain with clippy and rustfmt" rust_ready
}

# ---- Installing ----

install_compiler() {
    if [ "$OS" = Darwin ]; then
        xcode-select --install || true
        die "Finish the installation in the window that opened, then run this again."
    fi
    install_packages gcc libc6-dev
}
install_brew() {
    local script
    script="$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)" ||
        die "Homebrew could not be downloaded. Check the internet connection and run this again."
    if [ "$YES" = 1 ]; then export NONINTERACTIVE=1; fi
    /bin/bash -c "$script" || die "Homebrew could not be installed. See https://brew.sh, then run this again."
    # Its folder isn't on the PATH yet.
    PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
    have brew || die "Homebrew is installed but was not found. Open a new terminal and run this again."
}
install_ffmpeg() {
    local dir
    brew list ffmpeg@7 >/dev/null 2>&1 || brew install ffmpeg@7 ||
        die "Homebrew could not install FFmpeg. Run brew doctor, then run this again."
    # Homebrew keeps this version out of the usual folders, so tell cargo.
    dir="$(brew --prefix ffmpeg@7)/lib/pkgconfig"
    [ -f "$dir/libavcodec.pc" ] || die "FFmpeg is incomplete. Run brew reinstall ffmpeg@7, then run this again."
    if [ -n "${PKG_CONFIG_PATH:-}" ]; then
        die "Your shell sets PKG_CONFIG_PATH, which hides FFmpeg 7.1. Add $dir to it, then run this again."
    fi
    if [ -f "$CONFIG" ] && grep -q '^ *\[env\]\|^ *PKG_CONFIG_PATH\|^ *env\.' "$CONFIG"; then
        die "$CONFIG has settings of yours. Add PKG_CONFIG_PATH = \"$dir\" under [env], then run this again."
    fi
    mkdir -p "$ROOT/.cargo"
    printf '\n# Written by scripts/setup.sh\n[env]\nPKG_CONFIG_PATH = "%s"\n' "$dir" >> "$CONFIG"
}
install_rust() {
    local script
    if ! have rustup; then
        script="$(curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs)" ||
            die "Rust could not be downloaded. Check the internet connection and run this again."
        sh -c "$script" rustup-init -y --profile minimal --default-toolchain none ||
            die "Rust could not be installed. See https://rustup.rs, then run this again."
    fi
    rustup toolchain install "$toolchain" --profile minimal --component clippy --component rustfmt ||
        die "Rust $toolchain could not be installed. Check the internet connection and run this again."
}
install_packages() { # Debian's names; the others are translated here.
    local sudo="" names=("$@")
    if [ "$(id -u)" != 0 ]; then sudo=sudo; fi
    if have apt-get; then
        $sudo apt-get update && $sudo apt-get install -y "${names[@]}"
    elif have dnf; then
        $sudo dnf install -y "${names[@]/libc6-dev/glibc-devel}"
    elif have pacman; then
        $sudo pacman -S --needed --noconfirm "${names[@]/libc6-dev/glibc}"
    else
        die "This Linux has none of apt, dnf and pacman. Install ${names[*]} yourself, then run this again."
    fi || die "${names[*]} could not be installed. See the message above, then run this again."
}

# ---- Go ----

case "$OS" in
    Darwin | Linux) ;;
    *) die "This script is for macOS and Linux. On Windows, run scripts\\setup.ps1 in PowerShell." ;;
esac

echo "EternalMonitor needs:"
look_at_everything

if [ "${#MISSING[@]}" != 0 ]; then
    if [ "$CHECK" = 1 ]; then
        echo "To install what is missing, run scripts/setup.sh"
        exit 1
    fi
    if [ "$YES" != 1 ]; then
        [ -t 0 ] || die "Nothing was installed. Run scripts/setup.sh --yes to install without a question."
        read -r -p "Install what is missing? [y/N] " answer
        case "$answer" in [yY] | [yY][eE][sS]) ;; *) echo "Nothing was installed."; exit 1 ;; esac
    fi
    for part in "${MISSING[@]}"; do
        case "$part" in
            compiler) install_compiler ;;
            brew) install_brew ;;
            pkg-config) brew install pkgconf || die "Homebrew could not install pkgconf. Run brew doctor, then run this again." ;;
            ffmpeg) install_ffmpeg ;;
            python) install_packages python3 ;;
            curl) install_packages curl ;;
            rust) install_rust ;;
        esac
    done
    echo "Now:"
    look_at_everything
    [ "${#MISSING[@]}" = 0 ] || die "Still missing: ${MISSING[*]}. Open a new terminal and run this again."
fi

echo
if [ "$STARTED_WITH_CARGO" = 0 ]; then
    echo "Ready. Open a new terminal, then try:"
else
    echo "Ready. Try:"
fi
if [ "$OS" = Darwin ]; then
    echo "  cargo test --workspace --locked"
    echo "  scripts/dev-ios.sh       # EM Dev on a simulator (requires Xcode and XcodeGen)"
    echo "  scripts/dev-host.sh      # EM Dev with a test pattern. Quit the installed host first."
else
    echo "  cargo test -p eternal-wire --locked"
    echo "  python3 -m unittest discover -s scripts"
    echo "For the Linux desktop dependencies, see LINUX.md. Then run:"
    echo "  python3 scripts/install-linux.py"
fi
