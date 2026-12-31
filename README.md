<div align="center">

**English** · [Español](i18n/README.es.md) · [العربية](i18n/README.ar.md) · [简体中文](i18n/README.zh-Hans.md) · [हिन्दी](i18n/README.hi.md) · [Русский](i18n/README.ru.md) · [日本語](i18n/README.ja.md) · [Português (Brasil)](i18n/README.pt-BR.md) · [Français](i18n/README.fr.md) · [Deutsch](i18n/README.de.md) · [한국어](i18n/README.ko.md)

<img src="docs/assets/icon.png" width="88" height="88" alt="EternalMonitor logo">

# EternalMonitor

Use your iPad or iPhone as a second screen for Windows and Mac.<br>
Free forever. Open source.

[![Download](https://img.shields.io/github/v/release/sidebandstudio/EternalMonitor?style=for-the-badge&label=Download&color=e8ff47&labelColor=e8ff47)](https://eternalmonitor.dev/download.html)
[![Docs](https://img.shields.io/badge/Docs-333339?style=for-the-badge)](https://eternalmonitor.dev/docs/)
[![Discord](https://img.shields.io/badge/Discord-333339?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/Xc7NykBZ6z)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/readme/hero.png">
  <img src="docs/assets/readme/hero.webp" width="860" alt="A window moves from a monitor onto the iPad beside it. An Apple Pencil draws a boat in it. Then the iPhone moves, and so does the picture in a video call on the PC.">
</picture>

</div>

<a id="download"></a>

## Get it

| On your computer | On your iPad or iPhone |
| --- | --- |
| **Windows 10 or 11**<br>[Download for Windows](https://github.com/sidebandstudio/EternalMonitor/releases/latest/download/EternalMonitor-Setup.exe) | **iPad**<br>[Get it on the App Store](https://apps.apple.com/app/id6774838098) |
| **Mac with an Apple chip**<br>[Download for Mac](https://eternalmonitor.dev/download.html#mac) | **iPhone and iPhone Duo**<br>[Get it on the App Store](https://apps.apple.com/app/id6774838098) |

The Windows installer is signed, and each [release page](https://github.com/sidebandstudio/EternalMonitor/releases/latest) lists its SHA-256.

## What it does

<table>
  <tr>
    <td width="50%" valign="top"><img src="docs/assets/readme/second-screen.webp" width="400" alt=""><br><b>Second screen.</b> Extend your desktop onto your iPad or iPhone, or mirror any monitor at up to 120 fps.</td>
    <td width="50%" valign="top"><img src="docs/assets/readme/drawing.webp" width="400" alt=""><br><b>Drawing tablet.</b> Draw in your art apps with Apple Pencil pressure and tilt. No tablet driver needed.</td>
  </tr>
  <tr>
    <td valign="top"><img src="docs/assets/readme/touch-and-sound.webp" width="400" alt=""><br><b>Touch, keyboard and sound.</b> Tap, scroll, type on a hardware keyboard and play computer audio on the iPad or iPhone.</td>
    <td valign="top"><img src="docs/assets/readme/cable.webp" width="400" alt=""><br><b>Wi-Fi or cable.</b> Stream over your local network, or plug in a USB cable that also charges your device.</td>
  </tr>
  <tr>
    <td valign="top"><img src="docs/assets/readme/webcam.webp" width="400" alt=""><br><b>Webcam.</b> Use your iPhone or iPad as a 1080p camera in Zoom, Teams or Discord on Windows 11, only after you tap to allow it.</td>
    <td valign="top"><img src="docs/assets/readme/deck.webp" width="400" alt=""><br><b>Deck.</b> Put buttons on your iPad or iPhone for volume, your microphone, music, shortcuts, programs, folders, web pages and OBS.</td>
  </tr>
</table>

## Free forever

EternalMonitor is free forever. No subscription, no paid tier, no trial, no ads and no account. The code is open source under the MIT license right here, so nobody can take it away.

## Help

- [Read the docs](https://eternalmonitor.dev/docs/)
- [Fix a problem](https://eternalmonitor.dev/docs/fix-a-problem/)
- [Ask on Discord](https://discord.gg/Xc7NykBZ6z)
- [Open an issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)

## Build from source

For the [Linux desktop app](LINUX.md), install the display and media dependencies first. The guide covers Wi-Fi and USB pairing, second screens, Apple Pencil, Deck and camera support on Wayland and X11.

Install the build tools for your platform.

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

**Testing a change?** [Run EM Dev](CONTRIBUTING.md#test-with-em-dev) to try an optimized build with a blue icon and separate settings. Share the revision, what you tried and what happened so someone else can repeat your test.

See the [build guide](https://eternalmonitor.dev/docs/build/) for Windows, macOS, the iPad app, tests and environment variables. [ARCHITECTURE.md](ARCHITECTURE.md) explains how it works.

The [Linux microphone preview](LINUX.md#share-the-ipad-microphone-experimental)
uses PipeWire. The instructions below apply to Windows.

### Try the microphone on Windows (experimental)

This source build can send microphone audio to an existing **Steam Streaming
Microphone** input. It needs both the Windows and iOS changes. The camera can
stay off. Once the driver is installed, Steam can be closed. EternalMonitor
does not install the driver or change your default devices.

1. On x64 Windows, open **Sound** > **More sound settings**. Check that
   **Steam Streaming Microphone** is enabled on both the **Playback** and
   **Recording** tabs. Build the host and place the x64 PortAudio v19
   runtime with WDM-KS support beside the host executable as
   `libportaudio64bit.dll`. Restart the host. Without the DLL the host does
   not offer microphone sharing or show its setup controls.
2. Connect the iPad to the PC as a screen using the paired private connection.
   Open the controls at the top of the picture. Tap **Microphone**, then
   **Share this time** or **Share automatically with this PC**. Allow the
   system microphone request. Automatic sharing is off by default and applies
   only to that paired PC. It is saved only after recording starts successfully.
   The camera has its own permission and Stop button.
3. Select **Steam Streaming Microphone** in your call. Other apps with access
   to this input may hear you. Headphones help avoid echo. The iPad meter
   shows your input before Windows processes it.
4. To end sharing, tap **Microphone on · Stop** on the iPad or **Stop** on
   Windows. Your screen stays connected. To start again now, open
   **Microphone** on the iPad and tap **Share this time**.

After Stop, switching cables or changing Drawing mode keeps the microphone
off. If you chose automatic sharing, it can start again the next time you
disconnect and reconnect to that PC. To revoke that choice, open
**Microphone** and tap **Turn off automatic sharing**.

- **Mute on PC** silences the virtual input while the iPad keeps sending
  audio. Press **Ctrl+Shift+M** with the Windows app in front to toggle mute.
  It stays muted across reconnects until you unmute or quit the Windows app.
- **Pause microphone** in **Settings → Advanced → Performance** blocks sharing
  until you choose **Continue**. Start sharing again on the iPad.
- The iPad uses voice processing to reduce echo and noise when available.
  For original audio, turn off **Use voice processing** before you share.
  If voice processing is unavailable, the iPad can use original audio.

If a call is silent, check the app's selected input, its mute switch and
desktop app access under **Privacy & security → Microphone**. On the PC,
**Settings → Advanced → Performance → Check microphone** checks the library
and both Steam devices without starting capture. If you see **Unavailable**, check
the DLL and both Steam endpoints, close other programs writing to the virtual
device, then choose **Try again**. If the audio driver stopped responding,
restart the host.

The Windows host adjusts speech gain automatically and uses about 2 ms of
lookahead to limit sudden peaks. It reads the Steam microphone's recording
level without changing it. If Windows cannot report that level, the host
reserves extra headroom and the microphone may sound quieter. A call app's
own gain control can still change the level after this step.

For a local test build, the following commands copy the non-ASIO PortAudio DLL
from the Windows x64 sounddevice wheel. Run them in PowerShell from the repo
root after a release build. The host itself does not need Python.

```powershell
py -m pip install --only-binary=:all: --no-deps --target build/portaudio sounddevice==0.5.6
Copy-Item build/portaudio/_sounddevice_data/portaudio-binaries/libportaudio64bit.dll target/release/
```

## Join in

You don't need code experience to help. Start with a typo in the docs, a translation, a device report or a [good first issue](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue). Read [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

[Help without coding](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed) · [Test a change](https://github.com/sidebandstudio/EternalMonitor/labels/needs%20testing) · [Review a translation](https://github.com/sidebandstudio/EternalMonitor/labels/area%3A%20localization)

## Built by these people

<!-- contributors:start -->
<a href="https://github.com/whoisaldo"><img src=".github/contributors/whoisaldo.webp" width="64" height="64" alt="Ali Younes" title="Ali Younes"></a>
<a href="https://github.com/Alitleis123"><img src=".github/contributors/alitleis123.webp" width="64" height="64" alt="Ali Tleis" title="Ali Tleis"></a>
<a href="https://github.com/itsmankirat"><img src=".github/contributors/itsmankirat.webp" width="64" height="64" alt="Mankirat Singh" title="Mankirat Singh"></a>
<a href="https://github.com/Duresa7"><img src=".github/contributors/duresa7.webp" width="64" height="64" alt="Duresa Kadi" title="Duresa Kadi"></a>
<a href="https://github.com/Mehmet-2222"><img src=".github/contributors/mehmet-2222.webp" width="64" height="64" alt="Mehmet" title="Mehmet"></a>
<a href="https://github.com/Karan4248"><img src=".github/contributors/karan4248.webp" width="64" height="64" alt="Karan anand" title="Karan anand"></a>
<a href="https://github.com/closedtab"><img src=".github/contributors/closedtab.webp" width="64" height="64" alt="Jasiu" title="Jasiu"></a>
<a href="https://github.com/Kivan12"><img src=".github/contributors/kivan12.webp" width="64" height="64" alt="Kivan12" title="Kivan12"></a>
<a href="https://github.com/Ceylan-T"><img src=".github/contributors/ceylan-t.webp" width="64" height="64" alt="Ceylan_Tao" title="Ceylan_Tao"></a>
<a href="https://github.com/piyushkumarr16"><img src=".github/contributors/piyushkumarr16.webp" width="64" height="64" alt="Piyush Kumar" title="Piyush Kumar"></a>
<a href="https://github.com/StrillexC"><img src=".github/contributors/strillexc.webp" width="64" height="64" alt="StrillexC" title="StrillexC"></a>
<a href="https://github.com/Feycry"><img src=".github/contributors/feycry.webp" width="64" height="64" alt="Feycry" title="Feycry"></a>
<a href="https://github.com/naman0r"><img src=".github/contributors/naman0r.webp" width="64" height="64" alt="Naman Rusia" title="Naman Rusia"></a>
<a href="https://github.com/zhll6502-glitch"><img src=".github/contributors/zhll6502-glitch.webp" width="64" height="64" alt="zhll6502-glitch" title="zhll6502-glitch"></a>
<a href="https://github.com/Song-d-s"><img src=".github/contributors/song-d-s.webp" width="64" height="64" alt="Dansaem Song" title="Dansaem Song"></a>
<a href="https://github.com/shijianover"><img src=".github/contributors/shijianover.webp" width="64" height="64" alt="shijianover" title="shijianover"></a>
<a href="CONTRIBUTING.md"><img src=".github/contributors/you.svg" width="64" height="64" alt="You?" title="Join them"></a>
<!-- contributors:end -->

## License

EternalMonitor is released under the [MIT License](LICENSE), © 2026 Sideband Studio.
The Windows installer also ships third-party components under their own licenses, including the [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) and FFmpeg.
