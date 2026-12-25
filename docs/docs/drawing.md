---
title: Set up Apple Pencil and Drawing mode
description: Turn on Drawing mode or Graphics tablet in EternalMonitor and configure Windows Ink in Clip Studio Paint, Krita, and Photoshop.
keywords: apple pencil, drawing mode, pressure, tilt, windows ink, clip studio paint, krita, photoshop, graphics tablet, osu
---

Apple Pencil works as a Windows pen with pressure and tilt. No tablet driver is needed, and a USB cable gives the steadiest strokes.

## Which Apple Pencils have pressure

Apple Pencil (1st or 2nd generation) and Apple Pencil Pro send pressure and tilt. Apple Pencil (USB-C) has no pressure sensor, so its strokes stay one width.

## Turn on Drawing mode

Drawing mode ignores your palm and fingers on the canvas and mutes PC audio.

<!-- stable -->

**In Stable**

Open **Settings** on your iPad, turn on **Drawing mode**, and tap **Reconnect now to apply** (or reconnect). Tap the round sliders button in the top right corner for controls.

<!-- beta -->

**In the Beta**

Click **iPad settings** on the PC and turn on **Drawing mode**. Your iPad reconnects by itself. Switch **Drawing mode** off from the iPad's top bar or on the PC.

![Drawing mode, under iPad settings in the PC window: turn on its switch.](pictures/drawing-mode.webp)

<!-- end -->

## Set up your art app

Open your art app normally, because running it as administrator can block the pen.

- Clip Studio Paint: open **Preferences**, then **Tablet**, choose **Tablet PC** under **Using tablet service**, then test pressure under **File**, **Pen Pressure Settings**.
- Krita: open **Settings**, **Configure Krita**, **Tablet settings**, choose **Windows 8+ Pointer Input** under **Tablet Input API**, and restart Krita.
- Photoshop: reads Windows Ink by itself. Check that your brush's **Shape Dynamics** use **Pen Pressure**.
- Other apps: pick **Windows Ink** in pen or tablet settings.

## Use your iPad as a graphics tablet

Draw on your iPad while watching your PC monitor, with no picture or sound sent. Stable needs the iPad app from [TestFlight](https://testflight.apple.com/join/ppc9QfXc).

<!-- stable -->

**In Stable**

1. In iPad **Settings**, turn on **Control PC** or **Drawing mode**.
2. On the PC's **Stream** page, under **Use the iPad as**, pick **Graphics tablet** and choose a monitor under **Map to**.

   ![Use the iPad as, in the PC window: click Graphics tablet.](pictures/drawing-graphics-tablet-stable.webp)
3. On the iPad, tap **Active area** to adjust the pad, or **Blank screen** to hide guides (tap the top edge for controls).

<!-- beta -->

**In the Beta**

1. Click **iPad settings** on the PC and turn on **Touch controls this PC** or **Drawing mode**.
2. Choose **Graphics tablet** from the iPad's top bar or the PC window. With multiple monitors, click one in the PC window.

   ![The controls at the top of the iPad: tap Graphics tablet.](pictures/drawing-graphics-tablet.webp)
3. Open the top bar again for **Draw with**, **Drawing area**, or **Dim screen** to turn the pad black.

<!-- end -->

Pick **Apple Pencil** (rest your hand on the screen) or **Finger**. Set **Size**, **Horizontal position** and **Vertical position**, keep **Match display proportions** on, and tap **Done**. Tap **Reset area** to reset.

For osu!, turn on **Move without clicking** to aim with the pointer and click with your keyboard or mouse. It works without Apple Pencil hover.
