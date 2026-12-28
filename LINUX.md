# Mirror a Linux desktop

This source preview runs in a terminal. It sends H.264 video over Wi-Fi to
EternalMonitor 0.4 or later on an iPad or iPhone. It uses the CPU to encode.
It supports viewing only. Second screen, input, sound, USB, Deck and camera
are still out of scope.

On **Wayland**, the desktop asks which monitor to share. On **X11**, the
whole desktop is shared, including every monitor. Close private windows
before starting.

## Get the preview

If you already have the pull request checked out, skip this step.

```sh
git clone --depth 1 --branch feat/488-linux-host https://github.com/sidebandstudio/EternalMonitor.git
cd EternalMonitor
```

## Build on CachyOS or Arch Linux

Run these commands as your desktop user from the repository root. Install
the build tools and GStreamer plugins first.

```sh
sudo pacman -S --needed base-devel clang curl nasm python x264 opus libsecret \
    gst-plugins-base gst-plugins-good gst-plugin-pipewire
scripts/setup.sh
```

## Build on Ubuntu 24.04

```sh
sudo apt install build-essential curl pkg-config libclang-dev nasm libx264-dev libopus-dev \
    libsecret-1-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-base \
    gstreamer1.0-plugins-good gstreamer1.0-pipewire
scripts/setup.sh
```

## Start sharing

Open a new terminal in the repository if setup just installed Rust. The
desktop needs an unlocked Secret Service keyring, such as GNOME Keyring or
KWallet with Secret Service enabled. On Wayland, check that PipeWire and
your desktop's ScreenCast portal are running. For example, KDE Plasma uses
`xdg-desktop-portal-kde`.

```sh
scripts/linux-cargo.sh run --locked -p eternal-host -- --mirror
```

The helper uses FFmpeg 7.1 if available. Otherwise it downloads a pinned
FFmpeg source archive, verifies its SHA-256 checksum and builds it under
`target/`. The first build takes several minutes. Your system FFmpeg
stays in place.

1. On Wayland, choose one monitor and approve the share.
2. Put both devices on the same trusted network. Open EternalMonitor on the
   iPad or iPhone, select the Linux computer and enter the six-digit code
   from the terminal. If discovery fails, enter the computer's LAN IPv4
   address shown in the terminal. The stream uses UDP port 9876.
3. Minimize the terminal. Move a window, leave the screen still for a few
   seconds, then disconnect and reconnect. Press **Ctrl+C** in the terminal
   to end sharing. Start it again to check that the pairing persisted.

The preview requires encrypted pairing. It keeps the pairing keys in
Secret Service and settings under `$XDG_CONFIG_HOME/EternalMonitor`
(default `~/.config/EternalMonitor`). If the keyring is unavailable,
unlock it and restart the command.

Please report your distribution, desktop environment, Wayland or X11, GPU,
monitor resolution and what happened at each step on
[issue #488](https://github.com/sidebandstudio/EternalMonitor/issues/488).
Keep pairing codes, QR codes, raw logs and private screen contents out of
the report.

## Test with a virtual desktop

On Ubuntu, install `xvfb xauth x11-xserver-utils dbus-x11 gnome-keyring`
in addition to the build dependencies. Run `scripts/test-linux-mirror.sh`.
It creates a separate X server, session bus, home directory and keyring.
The reference client pairs with the host over loopback, decodes the
encrypted video and checks that black turns to white on the virtual screen.
