---
title: Picture and sound
description: Change picture sharpness, frame rate up to 120 fps, HEVC video format, fit or fill, and PC sound on your iPad.
keywords: picture, sound, audio, mute, sharper, smoother, frame rate, 120 fps, hevc, fit, fill, stutter, lag
---

Adjust picture sharpness and frame rate, fit the picture to your iPad, and turn PC sound on or off.

## Smoother or sharper

In 0.4 or later, click **iPad settings** on the PC and pick under **Picture**:

- **Automatic** balances sharpness and smoothness for your connection.
- **Sharper** makes text crisper on a cable or strong Wi-Fi.
- **Smoother** raises motion up to 120 fps on an iPad with ProMotion. In **Mirror**, your PC monitor must also run above 60 Hz.

   ![Automatic, Sharper and Smoother, next to Picture in the PC window: click Smoother.](pictures/picture-and-sound-smoother.webp)

On a slow connection, **Sharper** and **Smoother** drop back to **Automatic** for a while.

## Frame rate

Your PC and iPad use the lower of their two limits, up to 120 fps on ProMotion iPads.

**In 0.4 and later**

**Smoother** sets 120 fps. To pick 30, 60, 90 or 120 fps yourself, open **Settings**, click **Advanced** and change **Frame rate limit**. To cap one iPad, open **iPad settings**, click **Advanced** and change **Frame rate** (**Automatic** follows the PC).

**In 0.3.9**

On an iPad with ProMotion, open the app's **Settings** on the iPad and set **Frame rate** to 120.

## Video format (HEVC)

**In 0.4 and later**

On your computer, open EternalMonitor, click **Settings**, then **Advanced**, and find **Video format** under **Video**.

- **Windows** starts on **Automatic (H.264)**. Try **HEVC** for a sharper picture on a supported iPad or iPhone. If the picture goes black or stutters, switch back to **Automatic (H.264)**.
- **Mac** starts on **Automatic (HEVC)**. If the picture goes black or stutters, choose **H.264**.

On Windows, a screen wider or taller than 4096 pixels can use HEVC even on Automatic. If the graphics card can't handle the size, the processor can take over. If motion slows down, try a lower display resolution or mirror a smaller screen.

The browser viewer uses H.264 whichever option you choose.

**In 0.3.9**

If the picture goes black with HEVC, open **Settings** on your PC, click **Advanced** and turn off **Sharper video format (HEVC)**.

## Fit or fill

When mirroring a screen with a different shape from your iPad, fit shows the whole picture with bars on the edges. Fill uses the whole screen and trims the edges.

**In 0.4 and later**

While you mirror, tap the small bar at the top of the iPad, then **Picture**. It switches between **Show everything** and **Fill the screen**.

**In 0.3.9**

Open the app's **Settings** on the iPad and set **Picture** to **Fit** or **Fill**.

## PC sound on your iPad

PC sound plays on your iPad. You can mute it and keep the picture. **Drawing mode** mutes sound while on.

**In 0.4 and later**

Sound plays when the PC window says **Sound on iPad** and **Sound** in the iPad's top controls says **On this iPad**. Click **Sound on iPad** or change **Sound** on the iPad to mute.

![The PC window: click Sound on iPad.](pictures/picture-and-sound-sound.webp)

**In 0.3.9**

Sound plays when **Stream PC audio** is on in the PC window and **Play PC audio** is on in the iPad's **Settings**. Turn either off to mute.

## If the picture isn't smooth

- Move closer to your router or switch to 5 GHz Wi-Fi.
- Connect your PC by Ethernet, or connect your iPad with a USB cable.
- On a VPN or hotspot, open **Settings**, click **Advanced** and set **Packet size** to **Smaller** in 0.4 or later, or **1200** in 0.3.9.

Still stuttering or freezing? See [Fix a problem](fix-a-problem.md).
