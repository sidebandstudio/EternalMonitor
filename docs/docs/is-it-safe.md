---
title: Is EternalMonitor safe?
description: Yes. EternalMonitor is open source, signed on Windows, and streams straight between your devices. See what it installs, sends, and encrypts.
keywords: is eternalmonitor safe, eternalmonitor virus, privacy, security, sha-256, encryption, diagnostics
---

Yes. The code is public on [GitHub](https://github.com/sidebandstudio/EternalMonitor) under the MIT license, the Windows installer is signed, and your screen goes straight from your computer to your iPad and never to us. EternalMonitor is free forever, with no ads or account.

## What it installs on Windows

Setup installs the app and a display driver so Windows sees an extra screen. That's why Windows asks **Do you want to allow this app to make changes to your device?** and **Would you like to install this device software?**.

The installer, app, and update helper are signed by **Ali Younes**, who runs Sideband Studio. Check your download's SHA-256 on the [release page](https://github.com/sidebandstudio/EternalMonitor/releases/latest).

Windows may show a blue **Windows protected your PC** warning until it knows the signature. For a file from `eternalmonitor.dev`, click **More info**, then **Run anyway**.

## What it sends and doesn't send

Your screen, sound, webcam video, and pairing codes never go to us. Update checks read a small file from `eternalmonitor.dev` and send nothing about you. AI agents stay off until you turn them on, and send data only to their maker.

By default, Windows, iPad, and iPhone send diagnostics over HTTPS: device and graphics details, errors, connection summaries, local network addresses, and a random ID. Current builds strip PC, Windows user, user folder, iPad, and audio device names. Reports stay up to 30 days, plus 7 in backups. The Mac app sends nothing by itself. See the [privacy notice](https://eternalmonitor.dev/privacy.html).

Turn sharing off anytime:

**In 0.4 and later**

- Windows: open **Settings**, turn off **Share technical details**.
- iPad or iPhone: open **Settings**, **Diagnostics**, turn off **Share technical details**.

**In 0.3.9**

- Windows: open **Settings**, under **Support diagnostics**, turn off **Automatically share diagnostics**.
- iPad: open **Settings**, **Support**, **Diagnostics**, turn off **Automatically share diagnostics**.

Turning sharing off clears queued uploads. To delete sent reports, turn it off on each device, then email `hello@sideband.studio` with each ID from **Automatically share diagnostics**, **See what is shared**, or **Support ID**.

## Who can connect and what is encrypted

Your first Wi-Fi connection asks for a six-digit code or QR scan; USB needs no code. Keep the QR code private while shown. Forget devices with **Forget all iPads** in **Settings** on Windows, and **Forget paired PCs** on iPad or iPhone.

The picture, sound and what you type are encrypted when both devices use 0.4 or later. If either device has an older version, use a trusted network or a USB cable.

## Permissions on iPad, iPhone, and Mac

- iPad and iPhone **Local Network**: finds your computer on Wi-Fi.
- iPad and iPhone camera: scans the QR code, and in 0.4 or later runs the Windows 11 webcam after you tap **Front** or **Back**.
- Mac **Screen Recording**: shares your Mac's screen and sound.
- Mac **Accessibility**: lets touch and keyboard control your Mac.
- Mac **Local Network**: finds your Mac on Wi-Fi.

## Remove it completely

See [Update, go back or remove it](update.md#uninstall-eternalmonitor) to remove EternalMonitor on Windows, Mac, iPad, or iPhone.

## Report a security problem

Report issues privately through [GitHub's private vulnerability reporting](https://github.com/sidebandstudio/EternalMonitor/security/advisories/new) or `hello@sideband.studio`, without pairing codes.
