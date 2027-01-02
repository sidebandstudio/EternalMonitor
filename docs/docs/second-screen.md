---
title: Use your iPad as a second screen
description: Switch EternalMonitor between Second screen and Mirror, arrange which side your iPad sits on, and adjust text size or orientation.
keywords: second screen, extend, mirror, arrange screens, fine placement, pointer crossing, text size, upright, portrait, monitor, windows 10, windows 11, Mac
---

Use your iPad as an extra screen beside your monitor, or mirror a monitor you already have. Mirroring works on Windows 10 and Windows 11. Second screen is built for Windows 11 and works on some Windows 10 PCs.

## Switch between second screen and mirror

**In 0.4 and later**

Windows 11 starts in **Second screen** and Windows 10 starts in **Mirror**. Click **Second screen** or **Mirror** in the PC window while connected, or tap the bar at the top of your iPad to switch.

![Second screen and Mirror, in the PC window: click Mirror to switch.](pictures/second-screen-mode.webp)

**In 0.3.9**

Version 0.3.9 starts by mirroring your main screen. On the **Stream** page in the PC window, next to **Use the iPad as**, click **Second screen** or **Mirror my screen**. Your iPad reconnects by itself.

![Use the iPad as, in the PC window: click Second screen.](pictures/second-screen-mode-stable.webp)

To move a window onto your iPad in second screen mode, drag it past the edge of your main monitor.

## Choose which side your iPad sits on

**In 0.4 and later**

In the picture of your desk in the PC window, drag the iPad to where it sits, or select it and press the arrow keys. You can also tap **Position** in the top controls on your iPad. EternalMonitor remembers the side for each iPad.

![The picture of the desk in the PC window: drag the iPad to a free place beside the monitor.](pictures/second-screen-side.webp)

**In 0.3.9**

Click **Arrange screens** next to **Use the iPad as**. Windows opens **Display** settings, where you drag the screens into place.

## Line up the pointer with your desk

If your iPad sits below the right half of a monitor, you may want the pointer to cross only along that part of the bottom edge. In 0.4.1 and later, you can preview the crossing before you move the screen.

1. While connected in **Second screen**, turn on **Fine placement** in the picture of your desk on Windows or Mac.
2. Pick the monitor and **Below**, then drag the iPad to the right. The bright line shows where the pointer can cross. Turn off **Snap to guides** to drag past the center or ends.
3. Click the number beside **From left** to type an offset, or select the iPad and press the left or right arrow. Each press moves one pixel on Windows or one point on Mac. Hold Shift to move ten. For an iPad beside a monitor, use **From top** and the up or down arrows.
4. Click **Apply** to save this position for this device. **Cancel** leaves the screens where they were.

To change a saved position, click **Adjust position** or drag the iPad again. Turning off **Fine placement** discards any preview and returns to the simple layout on the last applied side.

The screens need a shared edge. If another monitor blocks the way, the arrows skip to the next free spot. If the iPad is the only link between two monitors, move it to an outside edge in the simple layout first.

For drawing on just part of a Windows monitor, [adjust the drawing area](drawing.md#map-your-hand-to-part-of-a-monitor).

## Text size and turning the iPad upright

In 0.4 or later, use **Text size** in the PC window to make everything larger or fit more on the screen. Click **Turn upright** for a tall screen. Both are also in the top controls on your iPad as **Text size** and **Upright**.

![Turn upright and Text size, in the PC window: click the larger A for bigger text.](pictures/second-screen-text-size.webp)

## Mirror a specific monitor

Open **Settings** on your PC:

**In 0.4 and later**

Click **Advanced** and pick the monitor under **Mirror this monitor**.

**In 0.3.9**

Pick the monitor under **How the iPad shows your PC**.

## How the extra screen goes away

The extra screen exists only while your iPad is connected. When you disconnect, Windows removes it after a few seconds. You can close the PC window and stay connected.

**In 0.4 and later**

Click the EternalMonitor icon near the clock and click **Disconnect**. Your iPad stays disconnected, even on a cable, until you click **Connect again**, replug the cable or tap your PC on the iPad.

**In 0.3.9**

Right-click the EternalMonitor icon near the clock and click **Stop** to disconnect and remove the second screen.

If Windows still shows an extra monitor, click **Quit** from that icon and open EternalMonitor again.
