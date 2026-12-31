---
title: Set up and edit Deck buttons
description: Add, move, and configure Deck buttons and OBS controls in EternalMonitor on Windows or Mac.
keywords: stream deck alternative, ipad macro pad, deck buttons, obs remote, iphone buttons pc mac
---

Install [EternalMonitor 0.4 or later](install.md) on both devices.

The Deck turns your iPad or iPhone into on-screen buttons for sound, music, shortcuts, programs, folders, web pages, and OBS on your Windows PC or Mac.

## What you need

- A 64-bit PC with Windows 10 version 1809 or later, or Windows 11, or a Mac with an Apple chip and macOS 14 or later.
- An iPad with iPadOS 17 or later, or an iPhone with iOS 17 or later.
- Both devices connected over Wi-Fi or USB. See [Connect your iPad](connect.md).

## Open the Deck

**Buttons only**

1. On your computer, open EternalMonitor.
2. Click **Deck**. The buttons fill your iPad or iPhone.

   ![Graphics tablet and Deck, in the PC window: click Deck.](pictures/deck-open.webp)

**Over your screen**

1. On your iPad or iPhone, tap the small bar at the top of the picture. If you [hid the bar](touch-and-keyboard.md#open-the-controls-or-hide-the-bar), hold one finger where it was. A three-finger tap also works outside Touchscreen mode.
2. Switch from **Screen** to **Deck**.
3. Tap **Full screen** to show only the buttons.

An iPhone vibrates lightly when you press a button.

## What a button can do

- **Sound.** Change volume, mute speakers, or mute your microphone.
- **Music.** Play, pause, and skip tracks.
- **Shortcuts.** Press copy, paste, full screen, or your own keys.
- **Open things.** Open programs, folders, and web pages.
- **OBS.** Switch scenes, record, and go live.

> **Note:** On a Mac, shortcuts and playback need Accessibility permission, and music shows Play or pause without track titles or cover art. On Windows, a muted microphone stays muted after closing or uninstalling EternalMonitor until you unmute it.

## Change your buttons

**On your computer**

1. In the EternalMonitor window, with your iPad or iPhone showing the Deck, click **Change the buttons**. The **Buttons** page opens.
2. Your page is on the left. What you can add is on the right, under **Programs**, **Sound**, **Shortcuts**, and **More**.
3. Drag an item onto your page, or click it.
4. Click a button on your page to change its **Name** or **Picture**, move it with **Move back** and **Move on**, or click **Remove**.
5. Click the plus beside **Page 1** to add a page. **Undo** is at the top right.

**On your iPad or iPhone**

1. Tap **Add a button** to add an action, shortcut, or web page.
2. Hold a button to move it.

You can also ask your AI agent to add, rename, move, or remove buttons. See [Let your AI agent look after it](ai-agents.md).

## Connect OBS

You need OBS 28 or later on the same computer.

1. On your computer, open **Buttons** in EternalMonitor and choose **OBS**.

   ![The list under Buttons in the PC window: click OBS.](pictures/deck-obs.webp)
2. Open OBS, click **Tools**, then **WebSocket Server Settings**.
3. Tick **Enable WebSocket server** and click **Apply**.
4. Click **Show Connect Info**, copy the password, and paste it into EternalMonitor.

Going live and ending a stream need a second tap within half a second to four seconds, so an accidental double tap won't trigger either.

EternalMonitor is free forever under the MIT license, with no account or extra hardware.
