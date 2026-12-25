---
title: Fix a problem
description: Fix EternalMonitor connection, USB cable, black screen, stutter, sound, Apple Pencil, and second screen problems step by step.
keywords: troubleshoot eternalmonitor, ipad not found, usb not working, black screen, lag, no sound, apple pencil, second screen
---

Start with these three checks. They fix most problems.

## Try these first

1. Open both apps on the same home Wi-Fi, not a guest network. If two icons sit by the PC clock, right-click the extra one and click **Quit**.
2. Close and reopen both apps, then install any update. See [Update, go back or remove it](update.md).
3. Let your PC check for the cause.

<!-- stable -->

**In Stable**

On your PC, open **Stream**, click **Check connection**, click **Fix it** if offered, then **Check again**.

![The Stream page in the PC window: click Check connection.](pictures/fix-a-problem-check-stable.webp)

<!-- beta -->

**In the Beta**

On your PC, click **Help**, **Fix a problem**, and pick what went wrong. Or click **Help**, **Check connection**, and **Fix it** beside any finding.

![The Help menu in the PC window: click Fix a problem.](pictures/fix-a-problem-help.webp)

<!-- end -->

For an exact message, see [What a message means](messages.md).

## My iPad doesn't find my PC

1. Put both devices on the same home Wi-Fi, not a guest network, with your PC app open.
2. On your iPad, open Apple **Settings**, **Privacy & Security**, **Local Network**, and turn on **EternalMonitor**.
3. On your PC, run **Check connection** and click **Fix it** for firewall warnings. If you clicked **Cancel** on **Windows Security**, run `EternalMonitor-Setup.exe` again.
4. Connect by code or address.

<!-- stable -->

**In Stable**

On your PC, open **Stream** and click **QR code**. On your iPad, tap **Scan QR code**, or type **Address** and tap **Connect**.

<!-- beta -->

**In the Beta**

On your iPad, tap **It isn't here**, **Scan the code**. Click **I have it already** on your PC if it shows the app code. Or open **Settings**, **Advanced**, **Network** for **Address**, then tap **It isn't here**, **Type an address**, **Connect** on your iPad.

<!-- end -->

When it works, your PC appears on your iPad.

## The cable doesn't connect

1. Try another USB cable. Your iPad's cable carries data. Some cheap cables only charge.
2. Plug your iPad into your PC and unlock it.
3. On your iPad, tap **Trust** if asked **Trust This Computer?**, then enter your passcode.
4. Check USB setup below, unplug and replug the cable, and open EternalMonitor on your iPad.

<!-- stable -->

**In Stable**

Install **Apple Devices** from the Microsoft Store and keep it open. It needs Windows 10 version 22H2 or Windows 11. Tap **Turn on** on your iPad's **USB cable** card if shown.

<!-- beta -->

**In the Beta**

Connect your PC to the internet the first time. If it says **Sorry, the cable didn't connect**, click **Install**, or **Use Apple Devices** if installed. On your iPad, tap **It isn't here**, **Use a cable** if cable access is off.

![The PC window says Sorry, the cable didn't connect: click Install.](pictures/fix-a-problem-cable.webp)

<!-- end -->

When it works, your PC appears with no code. It shows **Connected by cable** in the Beta, or **An iPad is streaming over the cable.** in Stable.

## The picture is black or frozen

1. Check your PC screen first. Windows pauses the picture for:
   - Lock screens or prompts. Unlock or answer them.
   - Full-screen apps or display changes. Wait a moment.
   - Another recorder or meeting app. Close it.
2. On a laptop with two graphics cards, open Windows **Settings**, **System**, **Display**, **Graphics**. Pick **EternalMonitor**, choose **Power saving** or your screen's card, and reopen it.
3. If your laptop screen goes black in Second screen, save your work on the iPad, restart, and use Mirror.
4. Change the video format.

<!-- stable -->

**In Stable**

On your PC, open **Settings**, **Advanced**, and turn off **Sharper video format (HEVC)**.

<!-- beta -->

**In the Beta**

On your PC, click **Fix it** if it says **The picture keeps freezing**. Otherwise open **Settings**, **Advanced**, and set **Video format** to **Automatic**.

<!-- end -->

When it works, the live picture returns.

## It isn't smooth

1. Improve your connection:
   - Move closer to your router or use 5 GHz Wi-Fi.
   - Use a network cable on your PC, or USB.
2. If your PC says **Video is using the processor instead of the graphics card**, click **Use recommended settings** if shown. Otherwise update your graphics driver, click **Restart**, or mirror a smaller monitor.
3. On a VPN like Tailscale or a hotspot, lower **Packet size** below.
4. On a ProMotion iPad, raise the frame rate below. In Mirror, your PC monitor must show over 60 pictures a second.

<!-- stable -->

**In Stable**

On your PC, open **Settings**, **Advanced**, and set **Packet size** to **1200**. For smoother motion, open **Settings** on your iPad and set **Frame rate** to **120**.

<!-- beta -->

**In the Beta**

On your PC, open **Settings**, **Advanced**, and set **Packet size** to **Smaller**. Click **iPad settings**, **Smoother** for smoother motion.

<!-- end -->

When it works, motion stops stuttering.

## No sound

1. Turn on sound on both devices.

<!-- stable -->

**In Stable**

On your PC, open **Stream** and turn on **Stream PC audio**. On your iPad, tap the gear button for **Settings** and turn on **Play PC audio**. If sound stops, turn **Stream PC audio** off and on.

<!-- beta -->

**In the Beta**

On your PC, check for **Sound on iPad**. On your iPad, tap the top bar and check **Sound** is **On this iPad**. If sound stops, click **Sound on iPad** twice, or open **Settings**, **Advanced**, and turn **PC audio** off and on.

<!-- end -->

2. Turn off **Drawing mode**, which mutes PC sound.
3. On a Mac, press the volume keys after a power cut.

When it works, sound plays on your iPad.

## Touch or Pencil does nothing

1. Turn on touch control, and **Drawing mode** for Pencil.

<!-- stable -->

**In Stable**

On your iPad, tap the gear button for **Settings**, turn on **Control PC**, turn on **Drawing mode**, and tap **Reconnect now to apply**.

<!-- beta -->

**In the Beta**

On your PC, click **iPad settings** and turn on **Touch controls this PC**, or turn on **Touch controls your PC** from the top bar. Turn on **Drawing mode** under **iPad settings**.

<!-- end -->

2. Reopen your art app normally, not as administrator.
3. Pick Windows Ink:
   - In Clip Studio Paint, open **Preferences**, **Tablet**, **Tablet PC** under **Using tablet service**.
   - In Krita, open **Settings**, **Configure Krita**, **Tablet settings**, **Windows 8+ Pointer Input**, and restart.
   - In Photoshop, turn on **Pen Pressure** under **Shape Dynamics**.
4. Apple Pencil (USB-C) has no pressure sensor.

When it works, taps click your PC and harder strokes draw thicker lines.

## The second screen doesn't appear

1. Second screen is built for Windows 11 and works only on some Windows 10 PCs.
2. If Windows' display driver stopped responding, restart your PC.
3. If files are missing or blocked, click **Download installer**, run `EternalMonitor-Setup.exe`, then click **Try again** in Stable or **Fix it** in the Beta.
4. If blurry, open Windows **Settings**, **System**, **Display**, pick your iPad, and raise **Display resolution**.
5. If an extra monitor stays after disconnecting, right-click the icon by the clock, click **Quit**, and reopen EternalMonitor.

When it works, you can drag a window onto your iPad.

## Something else

Use **Send feedback** on your PC, [Sideband Discord](https://discord.gg/Xc7NykBZ6z), `hello@sideband.studio`, or a [GitHub issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose).

Include what you tried, your iPad model, Wi-Fi or USB, and logs:

<!-- stable -->

**In Stable**

On your PC, open **Performance**, **Copy logs**. On your iPad, open **Settings**, **Support**, **Diagnostics**, then **Export diagnostics** or **Copy diagnostics**.

<!-- beta -->

**In the Beta**

On your PC, open **Settings**, **Advanced**, **Performance**, **Copy logs**. On your iPad, open **Settings**, **Diagnostics**, then **Export diagnostics** or **Copy diagnostics**.

<!-- end -->

Otherwise copy **Support ID** from that screen. Never share pairing or QR codes.
