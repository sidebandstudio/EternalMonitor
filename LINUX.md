# EternalMonitor on Linux

This source preview runs the desktop app on Linux. Use EternalMonitor 0.4 or
later on your iPad or iPhone. You can pair, choose a screen, change picture
and audio settings, arrange your displays, set up Deck and OBS, use an iOS
camera or microphone, check performance and troubleshoot from the same window.

**Upgrading an earlier Linux preview.** Update the host and the iPad or
iPhone app together if you built from PR #489 through `077fd5f74`. Those
builds used the same flag for Linux that newer apps use for Apple Pencil
holds. Mixing versions can show the wrong desktop controls or offer a hold
that the host cannot release. Your existing pairings still work.

## Build and install

Start in a graphical session as your regular user. This branch is under
development. If you already have it, update your checkout.

```sh
git clone --depth 1 --branch feat/488-linux-host https://github.com/sidebandstudio/EternalMonitor.git
cd EternalMonitor
```

On Ubuntu 24.04 or Debian 13, install the host dependencies.

```sh
sudo apt install build-essential curl pkg-config python3 libclang-dev nasm \
    libx264-dev libx265-dev libopus-dev libsecret-1-dev libxkbcommon-dev libxkbcommon-x11-0 \
    libwayland-dev libgdk-pixbuf-2.0-dev librsvg2-common fontconfig \
    fonts-noto-core fonts-noto-cjk libpipewire-0.3-dev libgstreamer-plugins-base1.0-dev \
    gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-pipewire \
    gstreamer1.0-pulseaudio pipewire-bin pulseaudio-utils x11-xserver-utils \
    xcvt playerctl usbmuxd desktop-file-utils
```

On Ubuntu 26.04, use the same packages and add `clang-21 libclang-21-dev`.
The Rust bindings for FFmpeg 7 need a version of libclang before 22 because of
[a change in how Clang reports C types](https://github.com/rust-lang/rust-bindgen/pull/3278).
The build script looks for versions 18 through 21 alongside the system compiler.

On Arch or CachyOS, use these packages.

```sh
sudo pacman -S --needed base-devel clang21 curl nasm python x264 x265 opus libsecret \
    gst-plugins-base gst-plugins-good gst-plugin-pipewire libpulse pipewire \
    xorg-xrandr libxcvt libxkbcommon libxkbcommon-x11 wayland gdk-pixbuf2 librsvg fontconfig \
    noto-fonts noto-fonts-cjk playerctl usbmuxd desktop-file-utils
```

- Unlock a Secret Service keyring, such as GNOME Keyring or KWallet with Secret
  Service enabled. The host needs it to protect pairings.
- On Wayland, run PipeWire and the ScreenCast and RemoteDesktop portals for
  your session. Use `xdg-desktop-portal-kde` with Plasma and
  `xdg-desktop-portal-gnome` with GNOME. Plasma also needs `kscreen-doctor`.
- For hardware encoding, install your GPU driver and the appropriate development
  headers before building. On Ubuntu, `libffmpeg-nvenc-dev` supplies NVIDIA
  headers, `libva-dev` and `libdrm-dev` enable VA-API, and `libvpl-dev`
  adds Intel Quick Sync. AMD can use VA-API or an AMF-enabled build. The
  available choices depend on the build and the cards the user can access.

Run the toolchain setup, then build the optimized app. If setup installed
Rust, open a new terminal in the repository between these commands.

```sh
scripts/setup.sh
python3 scripts/install-linux.py
```

Open **EternalMonitor** in Applications. The installer prints the executable
path. It installs for this user under `$XDG_DATA_HOME` (usually
`~/.local/share`). For a development run with its own settings and pairings,
follow [Test with EM Dev](CONTRIBUTING.md#test-with-em-dev).

The build uses FFmpeg 7.1 from your system when available. Otherwise it
verifies the pinned source archive and builds the required shared libraries
under `target/`. The installer copies these libraries alongside the app.
H.264 software encoding needs libx264. H.265 software encoding needs libx265.

## Connect a device

1. Choose which permissions to grant in **Desktop access**. You can turn on
   **Touch, mouse and keyboard**, **Apple Pencil**, and **Deck** independently.
   Changing these grants disconnects the current device. Reconnect to use them.
2. Open the app on the iPad and choose the computer. Scan the QR code or
   enter the pairing code as prompted. The Linux host uses encrypted
   connections. A locked or unavailable keyring blocks new sessions.
3. Choose **Mirror**, **Second screen** or **Graphics tablet**. On Wayland,
   approve the desktop prompt. The iPad shows instructions while it waits.
   A second screen appears only when a connected device needs a picture.
   The host removes it on disconnect, when you switch away, or when you stop
   streaming. In **Graphics tablet** the iPad sends pen input without video.
   On X11, **Mirror** starts with the primary monitor. Choose another
   monitor in the window to share it instead. The command line's `--mirror`
   shares the entire X11 desktop unless you specify `--output NAME`.
4. Use **Settings** to change desktop access, audio, startup and tray behavior.
   If the desktop has no StatusNotifier tray, use the normal window controls.
   For diagnostics, open **Help → Fix a problem** or **Help → Check connection**.

### Check a live stream

Choose **Live performance** on Home or **Settings → Advanced → Performance**.
**Run diagnostics** checks the screen, connection and camera for two seconds.
It does not start the camera. While the desktop is waiting for permission,
the dashboard shows the approval request. Once sharing starts it shows
the capture mode, size and codec. The camera rate counts fresh pictures
sent to PipeWire, excluding repeats and black frames during approval.

Use **Copy** on the diagnostics card to share the short report. It omits
device names and network addresses. **Copy logs** provides the longer
support report.

### If the cable works but Wi-Fi doesn't

Use **Settings → Advanced → Address** to find the computer's LAN address.
Enter that address on the iPad. The following checks separate discovery
problems from a connection or permission problem.

- **The address works but the name is missing.** Check that both devices use
  the same local network and that multicast DNS reaches the iPad (UDP 5353).
  Check the selected network adapter, particularly with a VPN or a virtual
  network. Check Local Network permission for EternalMonitor on the iPad.
- **The address also fails.** Check the host's listening address and UDP port
  (9876 by default), your LAN firewall rules and guest Wi-Fi isolation.
  Keep access limited to your trusted network. No internet port forwarding
  is needed. If the pairing window reports a keyring problem, unlock the
  desktop keyring and reopen the host. Open **Help → Check connection →
  Firewall on this PC** to see the streaming port. Once the
  host is listening, enter the device's address to get a copyable UFW
  rule. The app never changes the firewall.
- **The computer connects but the picture waits.** Look on the Linux desktop
  for the sharing or input dialog. If sharing was refused, follow the
  instructions in the host and retry. Use the matching iOS build when
  possible. It receives video on the same Wi-Fi connection used to pair,
  even if the router changes the device's source port. With an older app
  the host can switch to that return address during startup if the app
  reports no video and requests progressively smaller packets.
- **USB** uses `usbmuxd`. Unlock both devices, connect a data cable, tap
  **Trust** if asked and open the iOS app. When Linux cannot confirm the
  desktop is unlocked, pair over Wi-Fi before using the cable.

#### Allow one IP address through UFW

On the Linux computer, check whether UFW is active.

```sh
sudo ufw status
```

If the status is `inactive`, skip the rule and continue with the network
checks above. If another program owns the streaming port, resolve that
conflict before changing any firewall rules.

On the iPad or iPhone, open **Settings → Wi-Fi**, tap the info button next
to the network and read **IP Address**. If UFW is active and you want to
allow this address, replace `192.168.48.2` with that address and `9876` with
the port shown in **Check connection**.

```sh
sudo ufw allow in proto udp from 192.168.48.2 to any port 9876
```

This rule matches traffic from that source address. Other rules still apply.
To remove a rule you added, enter the address you used then and check
**Original UDP port** in the same panel. You can still copy the removal
command after Wi-Fi connects. This command removes the example rule.

```sh
sudo ufw delete allow in proto udp from 192.168.48.2 to any port 9876
```

DHCP can assign the address to another device. Reserve it in your router,
or replace the rule when it changes. With another firewall, such as
firewalld or nftables, allow inbound UDP on the streaming port from the
device's address only. Discovery uses multicast UDP 5353. You can also
enter the computer's address on the device.

## Displays and input

Choose **Settings → Advanced → Second screen size** to match the iPad or
choose a preset, including 2360 × 1640 and 2360 × 1240. You can set a default
before connecting. The host remembers changes for each connected device.
Use the home page to turn or move a live second screen. Text size uses
display scaling where the session supports it, or a different resolution.
When the host restarts a stream, it waits to hear from the viewer again
before creating a monitor or asking you to share one.

| Desktop | Mirror and second screen | Pointer and touch |
| --- | --- | --- |
| Plasma Wayland | Share one monitor or choose **New Virtual Output**. On a virtual output, the host requests the iPad’s resolution and refresh rate. If Plasma limits the available rates, it uses the closest one at that size. With a single fixed mode, the host tries to rotate that output. If Plasma supplies empty frames after rotation, the host restores the working orientation and reports the actual size. You can retry without reconnecting. | Grant remote input. **Ease cursor crossing** uses a temporary KWin script during second screen sessions. |
| GNOME Wayland | Select **Virtual Monitor** to extend. Use **Allow Remote Interaction** for input. The host uses Mutter's display configuration for supported sizes and positions. | On an EIS connection the desktop must grant access and supply a touchscreen for the shared monitor. Where the desktop supplies only a pointer, as on GNOME 46, use fingers as a mouse. |
| Other Wayland | The portal must offer the requested source. The compositor controls display placement and mode changes. | The compositor and portal decide which input types are allowed. |
| X11 | Mirror shares the primary monitor by default. Choose a specific monitor in Advanced. Interactive extension needs a spare `VIRTUAL` or `DUMMY` output. A logical RandR monitor alone may only support viewing. | Pointer and keyboard use XTest. Direct multi-touch needs a working XInput touchscreen and access to `/dev/uinput`. |

**Ease cursor crossing** in **Desktop access** lets the mouse cross from
the long edge of the iPad to the nearest part of the smaller screen. It is
available on X11 and supported Plasma sessions. GNOME can help when
leaving the iPad if you grant pointer access and the compositor shares
cursor positions. Moving onto the iPad from the other screen is up to GNOME.
A held drag or Pencil stroke stays on the iPad.

On X11, **Touch, mouse and keyboard** lets you draw with the pointer in
**Graphics tablet** mode even without a virtual pen. On Wayland the tablet
pointer needs access to `/dev/uinput`. With **Apple Pencil** disabled,
tablet mode uses ordinary pointer input and creates no pressure device.

For pressure, tilt and hover, your user needs permission to create a pen via
`/dev/uinput`. Use a restricted device policy. Keep the host running as your
regular user. If necessary, map the tablet to the correct display in the
desktop's tablet settings. Turn **Show a ring where the Pencil is** on or off
in **Desktop access**. If a desktop cannot place an overlay in tablet mode,
the drawing app may still show its own pen cursor.

To use a Pencil Pro squeeze to hold a key or the middle mouse button,
allow **Touch, mouse and keyboard**. To use **Right-click** in the Pencil
menu, also allow **Deck**. End any other drag first. The click goes to
the tip on the shared screen. [Drawing with Apple Pencil](docs/pencil-drawing.md)
explains how to change the action.

On multi-GPU systems, **Settings → Advanced → Graphics card** lets you
choose a Linux graphics card. Restart the app to apply the change. This
sets a preference for drawing the window and automatic video encoding.
VA-API uses the selected card's render node. An explicit encoder choice
takes priority, and an unavailable card or driver triggers a fallback.

## Sound, Deck, camera and microphone

Audio uses PulseAudio or PipeWire-Pulse. With **Play on the PC too** off,
the desktop app moves sound to the iPad once it confirms playback. That
confirmation uses the screen controls. In a view-only session (all three
input permissions off in **Desktop access**) or when running without a
window with `--sound`, sound continues on the computer too.

Programs pinned to a different speaker keep playing there. Choosing another
output restores sound on the computer for this session. To move sound back
to the iPad, turn **Play on the PC too** on and then off.

Deck uses `pactl` and `playerctl`
for sound and playback. Shortcuts also require input permission. A Wayland
keyboard permission prompt can appear when using Deck alone. Press the
button again after approval. Set up OBS in the host. Deck can show local
album art from the player's cache. It skips desktop thumbnails, remote
images and files outside the user cache.

Choose **EternalMonitor** in a PipeWire camera app and approve the request
on the iPad or iPhone. The app can request 1920 × 1080, 1280 × 720 or
640 × 480 at 30 fps. The question shows the name the app gives PipeWire
when available. Two apps can give the same name. When PipeWire reports a
new reader, EternalMonitor pauses the picture for everyone until you
approve that reader or it closes. Restarting PipeWire or creating a new
camera stream requires fresh approval.

All approved readers share one picture. The host cannot recall frames
already sent to PipeWire or tell which apps are watching through another
app. Close other camera apps before sharing sensitive material.

When the window is hidden, the desktop can remind you to answer on the
device. Opening that notification only brings back the window. An app
that only lists V4L2 devices may not see a PipeWire source.

On desktops with logind, the host requests a brief delay to tell a connected
device when the computer goes to sleep or shuts down. Waking the computer
or cancelling shutdown lets it accept connections again.

### Share the iPad microphone (experimental)

Build both apps from this branch. On Linux, start PipeWire and your
usual session manager. Connect the iPad as a screen over a paired private
connection. Open the controls above the picture, tap **Microphone**, and
choose **Share this time** or **Share automatically with this PC**.
Allow microphone access on the iPad. The camera can stay off.

Choose **EternalMonitor Microphone** in the call app. The Dev build calls
it **EternalMonitor Dev Microphone**. Other apps with access to this input
can hear it too. EternalMonitor leaves your default input alone. The
virtual input stays silent between shares so a call can keep it selected.

- **Mute on PC** silences the input while the iPad keeps sending sound.
  With the desktop app focused, **Ctrl+Shift+M** toggles mute.
- **Stop** on either device ends sharing and leaves the screen connected.
  To share again during this connection, tap **Microphone** on the iPad.
  Automatic sharing is off by default. If you enabled it for this PC,
  it can start again the next time you connect.
- Under **Settings → Advanced → Performance**, **Pause microphone** blocks
  sharing until you choose **Continue**. **Check microphone** checks the
  PipeWire input without starting the iPad microphone. If a call is
  silent, also check the input and mute controls in the desktop sound
  settings and in the call app.

## Terminal and maintenance

The app also runs without a window. Choose one mode and explicitly enable
the features you need. Start it in your unlocked desktop session. Press
**Ctrl+C** to stop.

```sh
scripts/linux-cargo.sh run --release --locked -p eternal-host -- --extend --size 2360x1640 --input --pen --sound --ease-crossing
```

Use `--mirror` (optionally `--output NAME` on X11), `--extend` (default
1920 × 1080) or `--tablet`. Run the installed executable with `--help` for
all options, including `--fps`, `--hevc`, `--camera` and `--deck`.

The host listens on UDP 9876 by default. For a different port, put it
before the mode, as in `eternal-host 19876 --gui` or `eternal-host 19876 --mirror`.
**Restart EternalMonitor** keeps that port. Opening the desktop launcher
again after quitting uses the default. **Check connection** shows the
current port. Use the original port to remove a rule you added earlier.

Release checks link to available releases. For a source installation, update
the checkout and rerun `python3 scripts/install-linux.py`. Quit the host and
run `python3 scripts/install-linux.py --uninstall` to remove the installed
files, launcher and managed login entry. First the installed program takes
its `eternalmonitor` entry out of the AI agents it connected, where the app
wrote it, and only if it is still that installation's own (see
[AI agents](docs/ai-agents.md)). The script starts only the program that this
installation put in place, and only when nobody but you, or root above your
files, can change it, its libraries or a folder on the way to them; it starts
it without your `LD_*` or `NODE_OPTIONS` variables. It names every agent whose
entry is left for you, and where. Add `--dry-run` to only list what would go.
This keeps the keyring and preferences under `$XDG_CONFIG_HOME/EternalMonitor`
(usually `~/.config/EternalMonitor`).

## Optional browser viewer

Build with `--features browser-viewer` to test the browser viewer.
The browser needs H.264 decoding for WebRTC. Some Linux distributions
provide it separately. If the page asks for H.264, check the browser's
codec support before changing any firewall settings.
A browser with control can switch between Mirror and Second screen and
turn the second screen. Graphics tablet also needs desktop input access.
These choices last for the visit. A read-only browser keeps the PC's display
settings.

## Test the host

```sh
ETERNAL_TEST_ALL_FONTS=1 scripts/linux-cargo.sh test --workspace --locked --no-fail-fast
scripts/linux-cargo.sh test --locked -p eternal-host --lib -- --ignored every_language_font_draws_its_strings approval_and_error_frames_fit_each_language
scripts/linux-cargo.sh test --locked -p eternal-host --features browser-viewer --lib -- browser:: gui::browser_screen:: gui::browser_card:: gui::saved_browsers::
scripts/linux-cargo.sh test --locked -p eternal-host --features browser-viewer --test browser_viewer --test gui_linux
python3 -B -m unittest discover -s scripts -p 'test_linux_install.py'
```

Use disposable test sessions for desktop integration tests. The
[Linux CI setup](.github/actions/linux-host/action.yml) lists the required packages.

- `scripts/test-linux-mirror.sh` uses Xvfb, a private bus and keyring.
  A reference client pairs, decodes video, checks a color change and
  verifies the saved pairing. Run it again with `--translated-port` to
  test an older client whose local UDP port differs from the return port.
  With `busctl` installed, `--separate-builds` pairs both EM Dev and the
  regular app in that same test session and checks their keyring entries.
- For a private Xorg dummy display on `:149`, first run
  `sudo install -m 644 scripts/linux-test-dummy.conf /etc/X11/linux-test-dummy.conf`
  in the test VM. Run `scripts/test-linux-mirror.sh --extended` to move and
  rotate the screen, cross uneven edges, send input and verify separate
  content. It also checks 60 to 120 Hz and back on the virtual output,
  changes the Mirror frame rate without changing the primary display and
  checks cleanup even when the second screen fits the existing framebuffer.
  For direct multi-touch, follow **Test Pencil targeting, direct multitouch
  and contact release on the second screen** in
  [the Linux workflow](.github/workflows/ci.yml) inside a disposable VM.
  Set `RUNNER_TEMP` to a private temporary directory.
  That step enables hotplug for the test X server, grants temporary access
  to `/dev/uinput` and the test touchscreen, runs `--touch`, then restores
  the previous permissions. Never run this step on an active desktop.
- `scripts/test-linux-wayland.sh` exercises the portals on a private
  headless GNOME Shell, including a second connection after teardown.
  In a disposable VM with access to `/dev/uinput`, run it again with
  `--pencil` to check hover and drawing on the second screen. The test
  reads back both the ring position and the compositor's cursor with
  general mouse, touch and keyboard control turned off. Run it with
  `--refresh` to change only the second screen's refresh rate, 60 to
  120 Hz and back. The test checks the active rate in Mutter, including
  during a temporary slowdown, and verifies teardown after disconnect.
  Use `--cancel` to disconnect with the sharing dialog open. The dialog
  must close, and the next viewer must be able to share a new monitor
  using the same portal service.
  With GTK 3 and its Python bindings, `--touch` checks the coordinates of
  two independent fingers, cancellation, release on detach and Deck
  keyboard shortcuts at a native Wayland window on that monitor. It also
  checks a right-click at the tip and a shortcut with Ctrl held. On GNOME
  46, use `--touch-fallback` to check the same window receives mouse clicks
  and shortcuts while the host reports no touchscreen to the device.
- `scripts/test-linux-power.sh` tests sleep, wake, shutdown and cancellation
  on a private D-Bus with a simulated logind. The computer stays awake.
- `scripts/test-linux-tray.sh` uses a private D-Bus session to check
  tray actions, language changes, panel restarts and the notification
  that lets you reopen the window on Wayland.
- `scripts/test-linux-kwin.sh` checks cursor watcher cleanup with
  a private Plasma 6 compositor. It needs `kwin_wayland`, `qdbus6`, `busctl` and `gdbus`.
  In a disposable Plasma Wayland VM with custom virtual modes, run
  `ETERNAL_TEST_DESKTOP=kde-vm scripts/linux-cargo.sh test --locked -p eternal-host --lib plasma_changes_only_the_rate_of_the_second_screen -- --ignored --nocapture`.
  Grant access to **New Virtual Output**. The test checks that only this
  output changes from 60 to 120 Hz and back at 2360 × 1240, then closes.
  To check pen placement on Plasma, use a disposable VM with a single
  1024 × 768 monitor and access to `/dev/uinput`. Run
  `ETERNAL_TEST_DESKTOP=kde-vm scripts/linux-cargo.sh test --locked -p eternal-host --lib pencil_reaches_the_shared_wayland_monitor_without_keyboard_access -- --ignored --nocapture`.
  Choose **New Virtual Output** and allow pointer control. The test checks
  both bottom corners and the center of a taller 1920 × 1080 screen. It
  reads KWin’s cursor position even when the tablet hides the mouse.
- `scripts/test-linux-media.sh` uses a separate PipeWire graph. Run it in
  a test VM without physical audio devices to check audio, volume, mute,
  silence on the original speaker, audio recovery after a helper crash
  or server restart, camera size selection, viewer changes and the
  microphone signal through a separate recording app.
- `scripts/test-linux-uninstall.sh` checks a release install in a disposable
  home directory. It verifies which agent entries are removed, including
  when the app and uninstaller use different profiles.

### Test all iPad roles against the Linux desktop

Use a disposable GNOME Wayland session or an Xorg session with a spare
output. Start with a blank desktop and a working input device. Enable touch,
Pencil and Deck in the app in that session, then quit it. On GNOME, grant
remote interaction and select the physical or virtual monitor as requested.
Use a fresh test profile for each run. The following
build accepts test clicks and writes a pairing link into a private directory.
Keep that directory and the host logs private.

```sh
umask 077
export ETERNAL_E2E_DIR="$(mktemp -d)"
export ETERNAL_E2E_REAL_DISPLAY=1 ETERNAL_HEADLESS=1 ETERNAL_KEYRING_IN_MEMORY=1
scripts/linux-cargo.sh run --locked -p eternal-host --bin eternal-host \
  --features test-hooks,usb-direct -- --gui
```

On the Mac running iOS Simulator, set `EM_SIM_UDID` to the simulator ID.
Set `EM_ROLE_HOST` to the Linux machine's reachable `address:port` and
`EM_ROLE_DIR` to the local path to the same private directory. A private
mount or SSH file relay must carry `now.json` from Linux and `click.json`
back, preserving atomic replacements. Run `scripts/e2e_every_role.sh wifi`.
For a simulated cable, forward a Linux loopback port to the simulator's
TCP port 19871 (or `EM_ROLE_USB_PORT`), set `ETERNAL_USB_DIRECT` to the Linux loopback address and port
before starting a fresh host, and run `scripts/e2e_every_role.sh cable`.
If GNOME runs without a lock screen service, it cannot confirm that the
session is unlocked for new USB pairings. In that case, run
`scripts/e2e_every_role.sh cable --pair-over-wifi` with the same private
relay and both transports available. The simulator pairs over Wi-Fi, then
launches again with the cable listener on. The app may briefly reconnect
over Wi-Fi while the cable handshake completes.
Delete the private directories after stopping the test host.

The test reads the actual output list on Linux. It expects the original
monitors to stay connected and at most one extra output to appear. It
checks the active transport, received frame count and output state on
connection and after changes from both ends. Each connected role must
reach the requested transport and stay on it for five seconds. Without
the two `EM_ROLE_` variables the script runs its usual local test with a
simulated display driver.

## Test on hardware

Use a blank drawing and a test window. Note the current primary display,
resolution, refresh rate and scale before you start. On a laptop, keep
the built-in panel on for the first run.

1. **Start disconnected.** Open the host with Second screen selected.
   Check the desktop's display settings. The monitor count should stay
   the same until the iPad connects.
2. **Check both connections.** With USB unplugged, try discovery and then
   the PC's LAN address. Reconnect to the saved PC. Plug in a trusted data
   cable and check which connection the app reports. Unplug it and check
   that you can return to Wi-Fi. For a cable-only success, use the
   [Wi-Fi checks](#if-the-cable-works-but-wi-fi-doesnt).
3. **Extend the desktop.** Switch from Mirror to Second screen. On Plasma
   choose **New Virtual Output**. Move a window onto the iPad. Try the
   device size and the 2360 × 1240 preset. Compare the active mode in
   desktop settings with **Live performance**. A 120 Hz display can receive
   fewer than 120 frames per second. Check both values when changing the
   frame rate, rotating or reconnecting.
4. **Try unequal screen heights.** Put the iPad beside a shorter monitor
   with their tops aligned. On Plasma or X11, move the mouse from just
   below the shorter monitor's bottom edge toward that screen. Compare
   **Ease cursor crossing** off and on. With it on, the pointer should
   reach the nearest corner. Check that a held drag stays on the iPad.
5. **Draw.** Start with the pointer on the PC. Bring a hover-capable Pencil
   over the iPad and check where the pointer lands. Toggle **Show a ring
   where the Pencil is**. Try the corners, light and heavy strokes, tilt,
   lift and palm rejection in the drawing app. Repeat in Graphics tablet.
   For Pencil Pro, try **Right-click** from the menu over a blank part of
   the canvas. Set a squeeze to **Hold middle button**, pan, then release
   and hover. The canvas should stop moving. Disconnect during a stroke
   and check that no button stays down.
6. **Check media and Deck.** Reconnect in Mirror. Play a test sound and
   switch **Play on the PC too** off and on. Select another speaker.
   Try a Deck shortcut in a blank document. In a local call preview,
   request the camera and decline once before approving. With the camera
   running, check that a second reader needs approval too. Stop it on the
   iPad. For the microphone, use a local level meter to verify mute and Stop.
7. **Leave the session.** Return to Mirror, connect as a second screen
   again and disconnect. Check for a leftover monitor, a displaced
   desktop or a held input. Your selected speaker should stay selected.
   Quit the host and compare the layout and refresh rate with the starting
   values.

For a failure, record the exact step, distribution, desktop version,
Wayland or X11, GPU, app builds, device model and connection type. Include
the expected and actual result. **Run diagnostics → Copy** provides a
short report. Keep pairing codes, QR images, addresses, personal content
and raw logs out of public reports.
