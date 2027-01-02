---
title: Set up Apple Pencil and Drawing mode
description: Turn on Drawing mode or Graphics tablet in EternalMonitor and configure Windows Ink in Clip Studio Paint, Krita, and Photoshop.
keywords: apple pencil, drawing mode, pressure, tilt, windows ink, clip studio paint, krita, photoshop, graphics tablet, drawing area, fine adjustments, pen mapping, osu
---

Apple Pencil works as a Windows pen with pressure and tilt. No tablet driver is needed, and a USB cable gives the steadiest strokes.

## Which Apple Pencils have pressure

Apple Pencil (1st or 2nd generation) and Apple Pencil Pro send pressure and tilt. Apple Pencil (USB-C) has no pressure sensor, so its strokes stay one width.

## Turn on Drawing mode

Drawing mode ignores your palm and fingers on the canvas and mutes PC audio.

**In 0.4 and later**

Click **iPad settings** on the PC and turn on **Drawing mode**. Your iPad reconnects by itself. Switch **Drawing mode** off from the iPad's top bar or on the PC.

![Drawing mode, under iPad settings in the PC window: turn on its switch.](pictures/drawing-mode.webp)

**In 0.3.9**

Open **Settings** on your iPad, turn on **Drawing mode**, and tap **Reconnect now to apply** (or reconnect). Tap the round sliders button in the top right corner for controls.

## Set up your art app

Open your art app normally, because running it as administrator can block the pen.

- Clip Studio Paint: open **Preferences**, then **Tablet**, choose **Tablet PC** under **Using tablet service**, then test pressure under **File**, **Pen Pressure Settings**.
- Krita: open **Settings**, **Configure Krita**, **Tablet settings**, choose **Windows 8+ Pointer Input** under **Tablet Input API**, and restart Krita.
- Photoshop: reads Windows Ink by itself. Check that your brush's **Shape Dynamics** use **Pen Pressure**.
- Other apps: pick **Windows Ink** in pen or tablet settings.

## Use your iPad as a graphics tablet

Draw on your iPad while watching your PC monitor, with no picture or sound sent. Install [EternalMonitor 0.4 or later](install.md) on both devices for the current controls.

**In 0.4 and later**

1. Click **iPad settings** on the PC and turn on **Touch controls this PC** or **Drawing mode**.
2. Choose **Graphics tablet** from the iPad's top bar or the PC window. With multiple monitors, click one in the PC window.

   ![The controls at the top of the iPad: tap Graphics tablet.](pictures/drawing-graphics-tablet.webp)
3. Open the top bar again for **Draw with**, **Drawing area**, or **Dim screen** to turn the pad black.

**In 0.3.9**

1. In iPad **Settings**, turn on **Control PC** or **Drawing mode**.
2. On the PC's **Stream** page, under **Use the iPad as**, pick **Graphics tablet** and choose a monitor under **Map to**.

   ![Use the iPad as, in the PC window: click Graphics tablet.](pictures/drawing-graphics-tablet-stable.webp)
3. On the iPad, tap **Active area** to adjust the pad, or **Blank screen** to hide guides (tap the top edge for controls).

Pick **Apple Pencil** (rest your hand on the screen) or **Finger**. Set **Size**, **Horizontal position** and **Vertical position**, keep **Match display proportions** on, and tap **Done**. Tap **Reset area** to reset.

For osu!, turn on **Move without clicking** to aim with the pointer and click with your keyboard or mouse. It works without Apple Pencil hover.

## Map your hand to part of a monitor

In **Graphics tablet** with 0.4.1 or later on both devices, you can draw near the bottom of the iPad while the pointer stays over a canvas near the top of your Windows monitor.

1. Pick the monitor in EternalMonitor on your PC. On the iPad, open the top bar, tap **Drawing area** and turn on **Fine adjustments**.
2. Choose **On this iPad**. Reduce the size, then drag the highlighted area to where your hand rests.
3. Choose **On the monitor**. Shrink the rectangle and drag it over the part of the screen you want to reach. The corners of your drawing area now match the corners of that rectangle.
4. Use the plus and minus buttons or keyboard arrows to adjust by 0.1 percentage points. Tap **Done** and try a stroke.

The iPad remembers where you draw. Turning off **Fine adjustments**, switching monitors or leaving **Graphics tablet** restores the full monitor as the target. To change where the pointer crosses between screens, see [Line up the pointer with your desk](second-screen.md#line-up-the-pointer-with-your-desk).
