---
title: Set up EternalMonitor on a Mac
description: Install EternalMonitor on your Mac, turn on Screen Recording and Accessibility permissions, and connect your iPad or iPhone.
keywords: mac, macos, apple silicon, m1, second screen, permissions, screen recording, accessibility, local network
---

EternalMonitor turns your iPad, iPhone or iPhone Duo into a second screen for your Mac, over Wi-Fi or a USB cable. It is free forever, open source under the MIT license, and needs no shared Apple Account.

## What you need

- A Mac with an Apple chip (M1 or later) and macOS 14 or later. Intel Macs are not supported.
- An iPad with iPadOS 17 or later, or an iPhone or iPhone Duo with iOS 17 or later.

## Install on your Mac

1. Download the `.dmg` file from [eternalmonitor.dev/download.html?channel=beta](https://eternalmonitor.dev/download.html?channel=beta).
2. Open it, drag **EternalMonitor** to **Applications**, and open it there. When macOS asks, choose **Open**.
3. Install **TestFlight** on your iPad or iPhone, open the [EternalMonitor beta invite](https://testflight.apple.com/join/ppc9QfXc), and tap **Accept**, then **Install**.

## Allow the three permissions

- **Screen Recording** lets your device show your Mac's screen and play its sound. Click **Open System Settings** in EternalMonitor, turn the switch on, then click **Reopen EternalMonitor**.

   ![The Mac window while Screen Recording is off: click Open System Settings.](pictures/mac-screen-recording.webp)
- **Accessibility** lets you tap, type and use shortcuts from your device. Click **Open System Settings** and turn the switch on. Without it you still see the picture, but can't control the Mac.
- **Local Network** lets your device find the Mac over Wi-Fi. When macOS asks, choose **Allow**.

## Connect and use as a second screen

1. Open EternalMonitor on your iPad or iPhone and tap **Find my computer**.
2. Tap your Mac and type the six digits it shows, or tap **It isn't here**, then **Scan the code**, and point the camera at the code on the Mac. A USB cable works too.
3. Move windows onto your iPad or iPhone as a second screen, or mirror your display. Open **Device settings** on your Mac to adjust device options.

## What you can do on a Mac

- Second screen and mirroring over Wi-Fi or USB.
- Touch as a mouse, keyboard and trackpad with **Accessibility** on. The keyboard bar shows **Option** and **Cmd**, and ⌘ works as Command.
- Apple Pencil with pressure and tilt, in apps that support a pen tablet. It needs **Accessibility** too.
- Mac sound on your device. It stays on your Mac until you switch it over.
- [Deck](deck.md) buttons and [AI agents](ai-agents.md).

The [webcam](webcam.md), **Touchscreen**, **Drawing mode** and **Graphics tablet** are for Windows.

To update, download the newest version from [eternalmonitor.dev/download.html?channel=beta](https://eternalmonitor.dev/download.html?channel=beta).
