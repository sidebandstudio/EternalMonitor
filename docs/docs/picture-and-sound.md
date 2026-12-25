---
title: Picture and sound
description: Change picture sharpness, frame rate up to 120 fps, HEVC video format, fit or fill, and PC sound on your iPad.
keywords: picture, sound, audio, mute, sharper, smoother, frame rate, 120 fps, hevc, fit, fill, stutter, lag
---

Adjust picture sharpness and frame rate, fit the picture to your iPad, and turn PC sound on or off.

## Smoother or sharper

In the Beta, click **iPad settings** on the PC and pick under **Picture**:

- **Automatic** balances sharpness and smoothness for your connection.
- **Sharper** makes text crisper on a cable or strong Wi-Fi.
- **Smoother** raises motion up to 120 fps on an iPad with ProMotion. In **Mirror**, your PC monitor must also run above 60 Hz.

   ![Automatic, Sharper and Smoother, next to Picture in the PC window: click Smoother.](pictures/picture-and-sound-smoother.webp)

On a slow connection, **Sharper** and **Smoother** drop back to **Automatic** for a while.

## Frame rate

Your PC and iPad use the lower of their two limits, up to 120 fps on ProMotion iPads.

<!-- stable -->

**In Stable**

On an iPad with ProMotion, open the app's **Settings** on the iPad and set **Frame rate** to 120.

<!-- beta -->

**In the Beta**

**Smoother** sets 120 fps. To pick 30, 60, 90 or 120 fps yourself, open **Settings**, click **Advanced** and change **Frame rate limit**. To cap one iPad, open **iPad settings**, click **Advanced** and change **Frame rate** (**Automatic** follows the PC).

<!-- end -->

## Video format (HEVC)

EternalMonitor uses H.264 by default and also supports HEVC. If the picture goes black with HEVC, open **Settings** on the PC and click **Advanced**:

<!-- stable -->

**In Stable**

Turn off **Sharper video format (HEVC)**.

<!-- beta -->

**In the Beta**

Set **Video format** to **Automatic**.

<!-- end -->

## Fit or fill

When mirroring a screen with a different shape from your iPad, fit shows the whole picture with bars on the edges. Fill uses the whole screen and trims the edges.

<!-- stable -->

**In Stable**

Open the app's **Settings** on the iPad and set **Picture** to **Fit** or **Fill**.

<!-- beta -->

**In the Beta**

While you mirror, tap the small bar at the top of the iPad, then **Picture**. It switches between **Show everything** and **Fill the screen**.

<!-- end -->

## PC sound on your iPad

PC sound plays on your iPad. You can mute it and keep the picture. **Drawing mode** mutes sound while on.

<!-- stable -->

**In Stable**

Sound plays when **Stream PC audio** is on in the PC window and **Play PC audio** is on in the iPad's **Settings**. Turn either off to mute.

<!-- beta -->

**In the Beta**

Sound plays when the PC window says **Sound on iPad** and **Sound** in the iPad's top controls says **On this iPad**. Click **Sound on iPad** or change **Sound** on the iPad to mute.

![The PC window: click Sound on iPad.](pictures/picture-and-sound-sound.webp)

<!-- end -->

## If the picture isn't smooth

- Move closer to your router or switch to 5 GHz Wi-Fi.
- Connect your PC by Ethernet, or connect your iPad with a USB cable.
- On a VPN or hotspot, open **Settings**, click **Advanced** and set **Packet size** to **1200** in Stable or **Smaller** in the Beta.

Still stuttering or freezing? See [Fix a problem](fix-a-problem.md).
