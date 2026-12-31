---
title: Set up the EternalMonitor camera on Windows 11
description: Pick EternalMonitor as your camera in Zoom, Teams, Discord, or OBS on Windows 11, switch between front and back cameras, and stop sharing.
keywords: iphone webcam windows 11, ipad webcam, zoom camera, teams camera, discord camera, obs camera
---

Install [EternalMonitor 0.4 or later](install.md) on both devices.

EternalMonitor turns your iPhone or iPad into a free webcam for Zoom, Teams, Discord, OBS, and other apps on Windows 11.

## What you need

- A Windows 11 PC with an Intel or AMD processor. Windows 10, Mac, and Arm PCs aren't supported.
- An iPhone with iOS 17 or later, or an iPad with iPadOS 17 or later.
- Both devices on the same Wi-Fi, or connected with a USB data cable.

## Start the webcam

1. Connect your iPhone or iPad to your Windows 11 PC. See [Connect your iPad](connect.md).
2. Keep EternalMonitor open on your iPhone or iPad.
3. Open Zoom, Teams, Discord, OBS, or another camera app.
4. Open its video settings and choose **EternalMonitor**.
5. Look at your iPhone or iPad and tap **Front** or **Back**.

   ![The iPad says Video Call wants to use this iPad's camera: tap Front or Back.](pictures/webcam-front.webp)

The camera stays off until you tap **Front** or **Back**. While it runs, your device shows a red frame and the icon next to your PC clock shows a red dot.

## Stop or turn off the camera

- Tap **Stop the camera** or **Stop** on your device, or click **Stop** in the small window next to the clock on your PC.
- Leaving EternalMonitor on your device, disconnecting, or closing your call app also stops the camera.
- To disable the webcam feature, open **Settings** on your device and turn off **Camera for video calls**. Turning **Camera for video calls** off in **Settings** on your PC removes **EternalMonitor** from your PC's camera list.

## Good to know

- The camera sends video only. Pick your microphone in your call app as usual.
- Some experimental Windows builds let you [share your microphone separately](https://eternalmonitor.dev/privacy.html#microphone). If you're sharing it, audio continues after you stop the camera. Tap **Microphone on · Stop** on your iPad or iPhone to stop the audio too.
- Video streams up to 1080p, dropping to 720p if your device gets warm or Wi-Fi is weak. A cable gives a steadier picture and charges your device.
- If **EternalMonitor** isn't in your camera list, connect your device first, then close Zoom, Teams, Discord, or OBS completely and reopen it.
- Video stays encrypted between your device and PC and never reaches our servers. EternalMonitor is free forever, with no account or ads.
