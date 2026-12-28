# Linux host preview

Run EternalMonitor from source on the Linux computer you want to share.
Use EternalMonitor 0.4 or later on your iPad or iPhone. Linux support is
experimental. In particular, second screens and remote input depend on the
desktop and display driver.

## Build and start

Check out the [Linux preview](https://github.com/sidebandstudio/EternalMonitor/pull/489).
If you already have the branch, pull the latest changes instead.

```sh
git clone --depth 1 --branch feat/488-linux-host https://github.com/sidebandstudio/EternalMonitor.git
cd EternalMonitor
```

On CachyOS or Arch, install the development packages and desktop tools.

```sh
sudo pacman -S --needed base-devel clang curl nasm python x264 x265 opus libsecret \
    gst-plugins-base gst-plugins-good gst-plugin-pipewire libpulse pipewire \
    xorg-xrandr libxcvt libxkbcommon playerctl usbmuxd
```

On Ubuntu 24.04, use the following packages.

```sh
sudo apt install build-essential curl pkg-config libclang-dev nasm libx264-dev libx265-dev \
    libopus-dev libsecret-1-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-base \
    gstreamer1.0-plugins-good gstreamer1.0-pipewire gstreamer1.0-pulseaudio \
    pipewire-bin pulseaudio-utils x11-xserver-utils xcvt libxkbcommon-dev playerctl usbmuxd
```

Run `scripts/setup.sh` as your usual user. If setup installed Rust, open a
new terminal in the repository. Start the window from your desktop session.

```sh
scripts/linux-cargo.sh run --locked -p eternal-host -- --gui
```

The helper uses FFmpeg 7.1 if available. Otherwise it checks the SHA-256
of a pinned source archive and builds FFmpeg under `target/`. It includes
software H.264 and, if the x265 development package is present, H.265.
The first build takes several minutes. The system FFmpeg stays in place.

## Connect

1. Unlock the desktop's Secret Service keyring, such as GNOME Keyring or
   KWallet with Secret Service enabled. On Wayland, run PipeWire and your
   desktop's ScreenCast portal, such as `xdg-desktop-portal-kde` on Plasma.
2. Choose **Mirror**, **Second screen** or **Drawing tablet**. Select only
   the controls you want to give paired devices. Click **Start session**.
   Approve any desktop prompts. Minimize the host window after pairing.
3. Put both devices on the same trusted network. Open EternalMonitor on
   the iPad or iPhone, select your computer and enter its six-digit code.
   If discovery fails, use the computer's LAN IPv4 address. Wi-Fi uses
   UDP port 9876. For USB, unlock the device, trust the computer and
   check that the system's `usbmuxd` service sees it. A new pairing over
   USB requires an unlocked Linux desktop. If your desktop does not report
   its lock state, pair over Wi-Fi first, then connect the cable.
4. Choose **End session** to stop. If you started a session from the
   terminal, press **Ctrl+C**. End sharing before changing monitor layouts.

Pairings use the encrypted transport and Secret Service. Settings live
under `$XDG_CONFIG_HOME/EternalMonitor` (default `~/.config/EternalMonitor`).
An unavailable keyring prevents sharing.

## Choose what to share

| Mode | Wayland | X11 |
| --- | --- | --- |
| Mirror | Select one monitor in the desktop picker. | A blank monitor field shares **all monitors**. Enter a name from `xrandr --listmonitors` to share one. |
| Second screen | Requires the portal's Virtual source type. The compositor controls the layout and supported sizes. | The host places the new display to the right. Interactive use needs a free `VIRTUAL` or `DUMMY` output. Choose a width divisible by eight. |
| Drawing tablet | Map the virtual pen in the desktop's tablet settings. | Map the virtual pen with the desktop's tablet settings or XInput. |

On GNOME, select **Virtual Monitor** in the picker. Turn on **Allow
Remote Interaction** if you chose input. For a virtual screen that supplies
a mapping ID without a size, the host uses the portal's EIS connection
to match the pointer to that screen. This requires a RemoteDesktop portal
with EIS support.

A Wayland refusal or unsupported virtual display ends setup. On X11 with
no spare virtual output, viewing can use a logical RandR monitor. Some
desktops ignore that monitor or confine the pointer to the original
display. If an extension fails, try an existing output in Mirror mode.
The host restores the layout it created on normal exit. If the process was
killed or the layout was edited separately, check Display Settings.

The terminal offers the same options. For example, to start an interactive
second screen with sound, run

```sh
scripts/linux-cargo.sh run --locked -p eternal-host -- --extend --size 1920x1080 --input --sound
```

| Option | What it enables |
| --- | --- |
| `--mirror` or `--mirror --output NAME` | Desktop or selected X11 monitor. |
| `--extend --size WIDTHxHEIGHT` | A separate display. Default 1920×1080. |
| `--tablet` | Pen only, without capturing or streaming the screen. |
| `--fps 30`, `60`, `90` or `120` | Requested frame rate. Default 60. |
| `--hevc` | Prefer H.265 when the host and client support it. |
| `--input` | Pointer and keyboard through XTest or the Wayland RemoteDesktop portal. Native multi-touch needs a portal granting touchscreen access. |
| `--pen` | Pencil pressure and tilt through a virtual Linux pen. Both pen modes need permission to open `/dev/uinput`. Use a restricted local device policy and run as your normal user. |
| `--sound` | Stereo computer output via PulseAudio or PipeWire-Pulse. |
| `--deck` | Deck controls for volume, media players and desktop applications. Shortcuts also require input. For OBS Studio, select Deck and **Set up OBS** before starting a session. The desktop keyring stores the OBS connection. |
| `--camera` | A PipeWire video source named EternalMonitor for apps that accept it. Approve the camera on the iOS device. Viewer discovery and automatic linking vary by desktop. |

## Test on hardware

Please report the distro, desktop, Wayland or X11, GPU, display sizes,
device model, OS versions and the first failing step on
[issue #488](https://github.com/sidebandstudio/EternalMonitor/issues/488).
Keep codes, QR images, private content and raw logs out of the report.

- Pair over Wi-Fi, leave a still picture for a minute, reconnect, then
  restart the host. Verify that the device stays paired.
- In Second screen, move a window between displays. Check that each
  displays different content. Try the four corners, drag, scroll and type.
  Disconnect during a drag, reconnect, stop and check the original layout.
- Try audio sync, a higher frame rate and HEVC. Test cable takeover, unplug
  and reconnect. Check the network indicator in the app.
- Draw in a pressure-sensitive app. Test tilt, hover, lift and the tablet
  mode with video off. Check Deck volume, mute, playback and shortcuts.
- Select EternalMonitor in a PipeWire camera client. Check refusal,
  approval, a second viewer, stopping the camera and closing the viewer.
- On Wayland also try cancelling the chooser and stopping the share from
  the desktop. Report unavailable portal options separately.

## Automated tests

Run `scripts/linux-cargo.sh test --workspace --locked --no-fail-fast`
with x265 installed. The two busy-port tests queue thousands of datagrams
before reading. They need a Linux receive buffer limit of at least 4 MiB
in the test VM. The optional browser tests use
`scripts/linux-cargo.sh test --locked -p eternal-host --features browser-viewer --lib browser::`.

On Ubuntu, install `xvfb xauth x11-xserver-utils dbus-x11 gnome-keyring`.
Run `scripts/test-linux-mirror.sh` for the isolated Xvfb test. It uses a
private home, session bus and keyring. A reference client pairs, decodes
encrypted video, checks a color change and reopens the saved pairing.

For extension, use a disposable Linux VM with `xserver-xorg-core` and
`xserver-xorg-video-dummy`. Inside that VM only, run

```sh
sudo install -m 644 scripts/linux-test-dummy.conf /etc/X11/linux-test-dummy.conf
scripts/test-linux-mirror.sh --extended
```

This starts a private dummy Xorg display on `:149`. The test keeps the
primary white, draws on the extension, checks the decoded frames, sends
encrypted keyboard and pointer input, then verifies key release and layout
restoration. Virtual tests cannot confirm physical cable, stylus, graphics
driver or desktop portal behavior.

In a disposable VM without physical audio devices, install `pipewire`,
`pipewire-pulse`, `wireplumber` and `dbus-x11`. Run
`scripts/test-linux-media.sh` to check output capture, Deck volume and
mute, and a PipeWire viewer linked with `pw-link`. This test checks frame
delivery and disconnects. It does not cover a particular conferencing
app's camera picker.

If your test user already has access to `/dev/uinput` in the VM, verify
that drawing tablet mode creates a pen without capturing the screen.

```sh
ETERNAL_TEST_TABLET=uinput scripts/linux-cargo.sh test --locked -p eternal-host \
    --lib tablet_has_a_pen_and_no_screen -- --ignored
```
