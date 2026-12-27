---
title: Questions people ask
description: Answers to common questions about EternalMonitor pricing, supported PCs, Macs, iPads, iPhones, USB cables, Apple Pencil, and privacy.
keywords: eternalmonitor faq, is eternalmonitor free, supported ipads, windows mac iphone, duet spacedesk alternative, multiple ipads
---

Here are straight answers to the questions people ask most about EternalMonitor.

## Price, license and studio

### Is EternalMonitor free, and will it stay free?

Yes. EternalMonitor is free forever, with no subscription, no paid version, no trial, no ads, and no account. It is open source under the MIT license, so the code can't be taken away either.

### Is EternalMonitor safe? Is it a virus?

Yes, it's safe. The source code is public on GitHub under the MIT license, the Windows installer is signed by Ali Younes, and your screen goes straight from your computer to your iPad without passing through our servers. See [Is EternalMonitor safe?](is-it-safe.md) for what it installs, sends, and encrypts.

### Do I need an account?

No. EternalMonitor requires no account to install or use on your computer or iPad. You only need an Apple Account to download the iPad or iPhone app from the App Store or TestFlight.

### Can I use EternalMonitor at work or commercially?

Yes. EternalMonitor is released under the MIT license, which allows both personal and commercial use at work at no cost.

### How is EternalMonitor different from spacedesk or Duet Display?

Unlike Duet Display, which requires a paid plan after a 7-day trial, and spacedesk, which is closed source and requires a paid license for commercial use, EternalMonitor is free and open source under the MIT license for personal and commercial use. See [Eight apps compared](https://eternalmonitor.dev/alternatives.html) for the full comparison.

### Who makes EternalMonitor?

EternalMonitor is made by Sideband Studio, run by Ali Younes. You can reach the studio at `hello@sideband.studio` or inspect the code at [github.com/sidebandstudio/EternalMonitor](https://github.com/sidebandstudio/EternalMonitor).

## Devices that work

### Which Windows PCs work with EternalMonitor?

EternalMonitor runs on 64-bit Windows 10 version 1809 or later, or Windows 11, with NVIDIA, AMD, or Intel graphics. Mirroring works on both Windows 10 and Windows 11, while Second screen is built for Windows 11 and works on some Windows 10 PCs. Windows PCs with Arm processors haven't been tested.

### Which iPads work with EternalMonitor?

EternalMonitor works on any iPad running iPadOS 17 or later. That covers every iPad released since 2018 and both 2017 iPad Pro models.

### Does EternalMonitor work on a Mac?

Yes, with an Apple chip, M1 or later, and macOS 14 or later. Follow the [Mac setup guide](mac.md) for version 0.4 or later. Macs with an Intel chip aren't supported.

### Does EternalMonitor work with an iPhone?

Yes, any iPhone or iPhone Duo with iOS 17 or later: iPhone XS, iPhone XR, iPhone SE 2nd generation and newer. Follow the [iPhone setup guide](iphone.md) for version 0.4 or later.

### Can I use more than one iPad at a time?

No. EternalMonitor connects to one iPad or iPhone per computer at a time. Disconnect the current device before connecting another one.

## Connections and features

### Does EternalMonitor work without Wi-Fi?

Yes. EternalMonitor works over a USB data cable without Wi-Fi, giving you a steadier picture and charging your device from a USB-C port. On Windows, version 0.4 or later needs internet access the first time you connect by USB. You don't need an Apple app. With 0.3.9, keep **Apple Devices** open on Windows 10 version 22H2 or Windows 11.

### Does Apple Pencil pressure work in EternalMonitor?

Yes, with tilt too. On Windows it reaches drawing apps through Windows Ink. On a Mac it works in apps that support a pen tablet. You need an Apple Pencil (1st or 2nd generation) or Apple Pencil Pro. Apple Pencil (USB-C) has no pressure sensor.

### How smooth is the picture in EternalMonitor?

EternalMonitor streams at up to 120 frames per second on an iPad with ProMotion, limited by the slower of your computer and iPad. Choose **Smoother** under **iPad settings** in 0.4 or later. In 0.3.9, set **Frame rate** to **120**.

### Is my connection encrypted in EternalMonitor?

EternalMonitor encrypts your picture, sound, and input when both devices run version 0.4 or later. If either device has an older version, use a trusted network or a USB cable.
