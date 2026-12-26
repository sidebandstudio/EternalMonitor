# Set up EternalMonitor

EternalMonitor turns your iPad into a screen for your Windows PC. You can
mirror your PC's screen, or add the iPad as a second screen next to your
monitor. Touch, Apple Pencil and a keyboard on the iPad control the PC.

Setup takes about 10 minutes. You install one app on the PC and one on the
iPad. Then you connect them over Wi-Fi or with a USB cable.

## What you need

- A 64-bit PC with Windows 10 version 1809 or later, or Windows 11. Mirroring
  works on Windows 10. Second screen is built for Windows 11 and only works on
  some Windows 10 PCs.
- An NVIDIA, AMD or Intel graphics card. Without one that can encode video,
  the picture uses the processor and may lag.
- An iPad with iPadOS 17 or later.
- **For Wi-Fi:** the PC and iPad on the same home or office network. Guest
  networks usually block devices from seeing each other.
- **For USB:** a USB cable that carries data. The cable that came with your
  iPad works. Some cheap cables only charge.
- **For USB, also Apple Devices**, Apple's free app from the Microsoft Store.
  Windows can only reach an iPad over a cable while Apple Devices is open.
  [Get Apple Devices](https://apps.microsoft.com/detail/9np83lwlpz9k).
  Apple Devices needs Windows 10 version 22H2 (build 19045) or Windows 11,
  so on older Windows 10 connect over Wi-Fi. To see your version, open
  **Settings**, **System**, **About**.

Install the Windows and iPad versions listed on eternalmonitor.dev/download.html.
These versions work together even when their version numbers differ.

## Step 1: Install EternalMonitor on your PC

1. Go to [eternalmonitor.dev/download.html](https://eternalmonitor.dev/download.html).
   Click **Download for Windows** to get the current stable release.
   Your browser saves **EternalMonitor-Setup.exe**.
2. Open **EternalMonitor-Setup.exe**.
3. If a blue **Windows protected your PC** window appears, click
   **More info**, then **Run anyway**. The installer is signed by **Ali Younes**,
   but the window can still appear for a while, until Windows knows the signature.
4. Windows asks **Do you want to allow this app to make changes to your
   device?** Click **Yes**.
5. The installer asks for a language, with your Windows language already
   chosen. Click **OK**; EternalMonitor opens in the same language. Click
   through the installer. Leave **Create a desktop shortcut** ticked if you
   want an icon on your desktop.
6. If Windows asks **Would you like to install this device software?**, click
   **Install**. This is the driver that lets the iPad be a second screen.
7. On the last page, leave **Launch EternalMonitor now** ticked and click
   **Finish**.

The first time, the EternalMonitor window opens with a short setup:

- **Welcome to EternalMonitor**: your language.
- **Starting EternalMonitor**: whether to **Start with Windows**.
- **How will your iPad connect?**: **Wi-Fi**, **USB** or **Both**. For USB it
  checks for Apple's Apple Devices app and offers **Get Apple Devices** if it
  is missing.
- **What should the iPad show?**: **Mirror my screen** or **Second screen**,
  and **Play PC audio**.
- **Connect your iPad**: the QR code and pairing code you use in Step 3. Click
  **Done**.

Click **Next** to go on, or **Skip setup** to keep the usual settings. To see
it again, click **Run setup again** in **Settings**. **Language** in
**Settings** changes the language at any time.

The window then says **Ready for your iPad**. Keep EternalMonitor running while
you use the iPad. You can close the window and keep your iPad connected.

### Windows tray

Click the EternalMonitor icon near the clock to reopen the window. If the
icon is hidden, click the up arrow first. Right-click the icon to switch
between **Mirror my screen** and **Second screen**, or to restart the stream.

<img src="docs/assets/windows-tray.png" width="334" alt="The Windows tray shows a connected iPad, Second screen selected and a separate Stop button.">

- **Stop** disconnects the iPad and removes the second screen from Windows.
  This can take a few seconds. Choose **Start** when you want to connect again.
- **Quit** exits EternalMonitor. To exit every time you close the window,
  turn off **Keep running in the system tray** in **Settings**.

If Windows still shows an extra monitor after you stop, choose **Quit** from
the tray and reopen EternalMonitor. Both actions retry display cleanup.

To open it later, use the desktop shortcut or search for **EternalMonitor** in
the Start menu. To have it open whenever you sign in to Windows, go to
**Settings** in the EternalMonitor window and turn on **Start with Windows**.

## Step 2: Install EternalMonitor on your iPad

1. On your iPad, open [EternalMonitor on the App Store](https://apps.apple.com/app/id6774838098).
2. Tap **Get**, then **Open**.

To try beta versions instead, install **TestFlight** and open the
[EternalMonitor beta invite](https://testflight.apple.com/join/ppc9QfXc)
on your iPad. Tap **Accept**, then **Install**.

## Step 3: Connect over Wi-Fi

1. Make sure the PC and iPad are on the same network, and EternalMonitor is
   open on the PC.
2. Open EternalMonitor on the iPad. The first time, a short setup asks for
   your **Language**, then explains **Local network**: tap **Continue**, and
   when iPadOS asks whether EternalMonitor can **find and connect to devices
   on your local network**, tap **Allow**. Without this, the iPad cannot see
   your PC. Its last step offers the ways to connect below. Any step can be
   skipped, and **Run setup again** in the app's settings opens it later. The
   language can also be changed under **Language** in the app's settings.
3. Choose one of these ways to connect:
   - **Tap your PC.** The iPad looks for PCs by itself. Tap your PC under
     **Found on this network** and it connects. While it says **Finding…**,
     wait a moment. If it says **Couldn't get its address**, type the
     **Address** instead. Tap **Find PCs** to look again. PCs you used before
     stay under **Recent**.
   - **Scan the QR code.** On the PC, click **QR code**. On the iPad, tap
     **Scan QR code**, allow the camera, and point it at the code on the PC.
   - **Type the address.** Type the **Address** shown in the PC window into
     the iPad, then tap **Connect**.
4. The first time you connect over Wi-Fi, the iPad shows **Pair with your PC**.
   Type the six-digit **Pairing code** from the PC window, then tap
   **Pair iPad**. Scanning the QR code skips this step. You only pair once;
   after that the iPad remembers your PC.

Your PC's screen now appears on the iPad. On the PC, the top of the window
says **Streaming to** followed by your iPad's name.

If Windows shows a **Windows Security Alert** about EternalMonitor, tick
**Private networks** and click **Allow access**. On Windows 11 the prompt is
titled **Windows Security** and asks **Do you want to allow public and private
networks to access this app?** Click **Allow**. The installer normally sets
this up for you.

## Step 4: Connect with a USB cable (optional)

A cable gives a steadier picture than Wi-Fi and charges the iPad. It needs
Apple Devices open on the PC, and Apple Devices needs Windows 10 version 22H2
(build 19045) or Windows 11. On older Windows 10, use Wi-Fi.

1. On the PC, install **Apple Devices** from the Microsoft Store:
   [apps.microsoft.com/detail/9np83lwlpz9k](https://apps.microsoft.com/detail/9np83lwlpz9k).
   It is free.
2. Open **Apple Devices** and leave it open. You can minimize it, but do not
   close it. EternalMonitor cannot use the cable while Apple Devices is
   closed. Wi-Fi works either way.
3. Plug the iPad into the PC and unlock the iPad.
4. The first time, the iPad asks **Trust This Computer?** Tap **Trust** and
   enter your iPad passcode. If Apple Devices on the PC asks to access the
   iPad, allow it.
5. Open EternalMonitor on the iPad. It connects over the cable on its own.
   USB needs no pairing code.

When it works, the iPad's **USB cable** card says **Connected to** your PC's
name **over the cable**, and the PC's **USB connection** row says **An iPad is
streaming over the cable.**

**If the PC says Apple Devices is missing or closed.** EternalMonitor checks
for this whenever an iPad is plugged in:

- **Your iPad is plugged in, but Apple Devices is not running.** Click
  **Open Apple Devices** and leave it open.
- **Your iPad is plugged in, but Apple Devices is not installed.** Click
  **Get Apple Devices**, install it from the Microsoft Store, open it and
  leave it open.

The iPad then connects on its own. If it doesn't after a few seconds, unplug
the cable and plug it in again.

If the iPad's **USB cable** card has a **Turn on** button, tap it. That
switches **Allow USB connections** back on in the app's settings on the iPad.

## Step 5: Use the iPad as a second screen (optional)

At first the iPad mirrors your main screen. To use it as an extra screen
instead:

1. At the top of the **Stream** page in the PC window, next to
   **Use the iPad as**, click **Second screen**. This works over Wi-Fi and USB.
2. If the iPad is connected, the stream restarts and the iPad reconnects by
   itself after a moment. If it isn't, the second screen appears as soon as it
   connects.
3. Drag a window past the edge of your main screen and it moves onto the iPad.

To choose which side of your main screen the iPad is on, click
**Arrange screens** next to the choice. Windows opens **Display** settings;
drag the screens into place. The extra screen exists only while the iPad is
connected. It goes away when you disconnect.

To mirror again, click **Mirror my screen**. To mirror one particular monitor,
open **Settings** and choose it under **How the iPad shows your PC**.

The iPad app's settings explain this under **Second screen or mirror**. The
choice is always made on the PC.

## Draw with Apple Pencil (optional)

Apple Pencil works as a pen in Windows drawing apps, with pressure and tilt.

1. In the app's settings on the iPad, turn on **Drawing mode**. This also turns
   on **Allow USB connections**.
2. Connect again. Drawing mode applies from the next connection. If you are
   already connected, tap **Reconnect now to apply**. A USB cable gives the
   smoothest strokes.
3. In your drawing app, pick the Windows pen setting. In Clip Studio Paint,
   choose **Preferences**, then **Tablet**, then **Tablet PC**, and set up pen
   pressure there.

In Drawing mode, fingers on the canvas are ignored and PC audio is muted. Tap
the round sliders button in the top right corner to show the controls. Apple
Pencil (USB-C) has no pressure sensor, so its strokes don't change width with
pressure. If the iPad says **Apple Pencil can't draw on this PC**, the PC has
an older EternalMonitor or a Windows 10 version before 1809. Update both.

## Use the iPad as a graphics tablet (optional)

Use this mode to draw on the iPad while watching a monitor connected to your
PC. The iPad sends input over Wi-Fi or USB. The PC sends no picture or sound.
You need EternalMonitor 0.3.9 or later on the PC and, for now, the iPad app from
[TestFlight](https://testflight.apple.com/join/ppc9QfXc). If you connect an iPad
whose app can't be a graphics tablet, the PC goes back to Second screen or
Mirror.

1. On the iPad, open **Settings** and turn on **Control PC**. **Drawing mode**
   also allows input.
2. On Windows, open **Stream**. Under **Use the iPad as**, choose
   **Graphics tablet**. Under **Map to**, choose **Main display** or a
   specific monitor. Connect the iPad again if it doesn't reconnect.
   This doesn't change which monitor **Mirror my screen** shows.
3. On the iPad, tap **Active area**. Choose **Apple Pencil** to rest your hand
   on the iPad while drawing. Choose **Finger** to tap and drag with a finger.
   Turn on **Move without clicking** to aim with the pointer and click with your
   keyboard or mouse, as in osu!. It works with an Apple Pencil that can't hover.
4. Set **Size**, **Horizontal position** and **Vertical position**. Each
   corner of the marked area maps to the same corner of the selected monitor.
   Keep **Match display proportions** on so circles stay round. Tap **Done**.

**Blank screen** hides the guides and controls. The active area stays in the
same place. Tap the top edge to bring the controls back. **Reset area** returns
the pad to its full, centered size.

If the selected monitor disconnects, input pauses. Reconnect the monitor or
choose another one under **Map to**. Click **Refresh displays** if the list
is out of date. To see the PC on the iPad again, choose **Mirror my screen**
or **Second screen** on the PC.

## Using EternalMonitor

- **Tap** to click. **Drag** to move something. **Two fingers** scroll.
  **Touch and hold** to right-click. Apple Pencil works as a pen in Windows.
- **Show the controls:** tap with **three fingers**. With **Control PC** off,
  a single tap works. The controls have **Keyboard**, a gear button for settings
  and **Disconnect**.
- **Sound:** PC audio plays on the iPad when **Stream PC audio** is on in the
  PC window and **Play PC audio** is on in the app's settings on the iPad.
- **Only watch, don't control:** turn off **Control PC** in the app's settings
  on the iPad.
- **Keyboard:** a keyboard attached to the iPad types on the PC. The ⌘ key
  works as Ctrl. Change it to the Windows key with **⌘ key acts as**.
- **Stream stats:** turn on **Show stream stats** in the app's settings on the
  iPad to see frame rate and connection quality.

The app's settings open from the gear button, at the top of the connect screen
or in the controls while streaming.

## Keep both apps up to date

The Windows and iPad apps can have different version numbers. Update the
device named in the message.

**On the PC**, a banner says **EternalMonitor … for Windows is available**.
If you installed with Setup and you're streaming, click **Update after streaming**
to keep your iPad connected. Stop streaming when you're ready, or use
**Stop and update** to start the update right away. Otherwise, use **Update now**.
Windows asks for permission before the installer runs. If Windows then asks
**Would you like to install this device software?**, click **Install**. That
update brings a newer second screen driver. When the app opens again, connect
your iPad. The banner confirms when the connected iPad
reports receiving video. If you switch iPads, it waits for the new iPad to
confirm its own picture.

If **Update now** opens the download page, run the Windows installer yourself.
**Later** hides the banner until the next day. A reminder window can also
appear while no iPad is connected. After **Later** it comes back at most
every three days.

In the PC window's **Settings**, **Check for updates automatically** turns the
daily check on or off. **Check now** checks right away.

**On the iPad:** open [EternalMonitor in the App Store](https://apps.apple.com/app/id6774838098)
and tap **Update** if an update is available.

**For beta testers:** the connect screen says **A new version is ready in
TestFlight**. Tap **Open TestFlight**, then **Update**. The app's settings show
the same message under **Updates**. A small window also says **A new version of
EternalMonitor is ready**. After **Later** it comes back at most every three
days. To get new versions without asking, open
TestFlight, tap **EternalMonitor** and turn on **Automatic Updates**.

The update check reads a small file from eternalmonitor.dev. It sends nothing
about you or your devices.

## If something goes wrong

On the PC, open **Stream** and click **Check connection**. Check the network,
Windows Firewall, USB, Second screen and app compatibility in one place.
USB is optional when you're using Wi-Fi. A check that couldn't finish
doesn't prove anything is broken. Use **Check again** after making a change.

Use **Fix it** only when offered for a blocking rule. **Get help** includes
a short summary that you can review before sending. If **Check for a fix**
appears, it looks for a Beta related to the issue. Opening the Beta page
doesn't install anything or change your update channel.

On iPad, you can paste an address with a port into the address field.
If the port conflicts with a port you entered, choose which one to use.
To stop retries while the iPad is offline or waiting for a paired PC, turn
off **Reconnect automatically** in the iPad app's **Settings**. You can
still tap **Try again**.

Find the message you see in the first column. Each one is quoted exactly as
the app shows it, so you can search this page for its first few words. The
apps use curly apostrophes (’) in a few messages; if a search finds nothing,
try fewer words. If your problem isn't here, see [Known issues](https://eternalmonitor.dev/known-issues.html).

### Messages on the iPad

| What the iPad says | What it means | What to do |
| --- | --- | --- |
| **No PCs found. Check that EternalMonitor is open on the PC and both are on the same Wi-Fi, not a guest network. Or type the Address shown on the PC.** | The iPad looked on its network and no PC with EternalMonitor open answered. | Check that EternalMonitor is open on the PC and both are on the same Wi-Fi, not a guest network. Tap **Search again**, or type the **Address** shown in the PC window. |
| **EternalMonitor can't look for PCs** | The iPad isn't allowed to search your local network. | Tap **Open Settings** and turn on **Local Network**, or go to **Settings > Privacy & Security > Local Network** and turn on **EternalMonitor**. Then tap **Search again**. A USB cable works without this setting. |
| **Couldn't search for PCs** | The iPad's search for PCs failed for a reason other than Local Network access. | Tap **Search again**, or scan the QR code or type the **Address** shown in the PC window. If it keeps failing, turn on **Local Network** for EternalMonitor in the iPad's Settings. |
| **Couldn't get its address. Type the Address shown on the PC.** under a found PC | The iPad saw the PC's name but not its address. | Type the **Address** shown in the PC window, then tap **Connect to PC**. |
| **Your PC didn't answer** | The iPad got no reply. | Wake your PC and check that **Stream** says **Ready for your iPad**. Join the same network, open **Check connection** on the PC and tap **Try again** on the iPad. If **Reconnect automatically** is on, the iPad can retry a paired PC when it finds and verifies it. |
| **Your PC answered, but no picture arrived** | The iPad didn't receive a complete picture. | Open **Stream** in EternalMonitor on the PC. If you're using Second screen, choose **Mirror my screen** (**Main display (mirror)** in 0.3.1). If you're already mirroring, click **Restart** on **Stream**. Tap **Try again** on the iPad. After two attempts without a picture, the iPad pauses automatic retries until you retry. |
| **That looks like the pairing code, not the PC's address** | A six-digit number was typed where the address goes. | Type the **Address** from the PC window, for example 192.168.1.20. The iPad asks for the code after it connects. |
| **That looks like your router's address, not your PC's** | Nothing answered at an address ending in .1, which is usually the Wi-Fi router. | Type the **Address** shown in the PC window. |
| **That address doesn't look right** | The iPad couldn't find anything by that name. | Type the **Address** exactly as the PC window shows it. |
| **We found your PC, but it didn't answer** | The PC appeared at that address on the same network. | On the PC, open **Stream**, select **Check connection** and look for a firewall warning. Then try again. |
| **Check the network first** | The address appears to be on a different network and the iPad didn't find your PC. | Join the PC's network and scan the QR code on **Stream**. |
| **Your iPad is offline** | Your iPad couldn't use the network. | Connect to Wi-Fi or use a USB cable. |
| **Check the network connection** | The iPad couldn't reach that address. | Check the PC's address and connect both devices to the same network. |
| **Your PC didn't answer over USB** | The cable connection failed. | Unlock your iPad and check it appears in Apple Devices on the PC. Tap **Trust** if asked. |
| **Local Network is turned off for EternalMonitor** | Local Network access is off for EternalMonitor on the iPad, so it can't reach the PC over Wi-Fi. | Tap **Open Settings** and turn on **Local Network**, or go to **Settings > Privacy & Security > Local Network** and turn on **EternalMonitor**. Then tap **Try again**. A USB cable works without this setting. |
| **Couldn't connect to your PC** | The connection failed for another reason. | Check that both are on the same Wi-Fi and that EternalMonitor is open on the PC, then tap **Try again**. |
| **This iPad couldn't start the connection** | Something on the iPad side didn't start. | Close EternalMonitor on the iPad and open it again. |
| **Pair with your PC** | This is the first Wi-Fi connection to this PC. | Type the six-digit **Pairing code** from the PC window and tap **Pair iPad**. You only do this once. |
| **That code didn’t match. Check the PC and try again.** | The code typed isn't the one the PC shows now. | Type the six digits currently shown on the PC. The code changes when someone clicks **New code** on the PC. |
| **Too many attempts. Wait before trying again.** | The PC stops accepting codes from an iPad for a minute after five wrong ones. After ten wrong codes from any iPads in ten minutes, it pauses code pairing for ten minutes and changes the code. | Wait until the button counts down, then enter the code again. If the PC's Stream page says code pairing is paused, scan the QR code, use a USB cable, or click **Resume code pairing** on the PC and type the new code. |
| **Lost the connection to your PC** | The PC stopped responding during the stream. | The PC may have gone to sleep, closed EternalMonitor, or lost its network. Wake it, check EternalMonitor is open, then tap **Try again**. |
| **Reconnecting to your PC…** | The iPad is trying to get the stream back by itself. | Keep EternalMonitor open on the PC and wait. |
| **Couldn't reconnect to your PC** | Every automatic attempt failed. | Check that the PC is awake and EternalMonitor is open, then tap **Try again**. |
| **The connection over the cable stopped** | The USB connection broke after it had started. | Keep EternalMonitor and Apple Devices open on the PC, unlock the iPad, then unplug the cable and plug it in again. |
| **The USB cable was disconnected** | The cable came out, or the PC lost it. | Plug the cable back in. The iPad reconnects by itself. |
| **USB connections were turned off** | **Allow USB connections** is off in the iPad app's settings. | Turn on **Allow USB connections** to use the cable again. |
| **Your PC ended the session** | Someone clicked **Stop** on the PC, changed a setting that restarts the stream, or closed EternalMonitor. | Tap **Try again** when the PC says **Ready for your iPad**. |
| **The connection to your PC ended** | The connection dropped, for example in a Wi-Fi stall, the PC ran into a problem, or EternalMonitor restarted itself on the PC. | Tap **Try again**. With **Reconnect automatically** on, the iPad tries again by itself first. |
| **Your PC went to sleep** | Windows put the PC to sleep while it streamed. | Wake the PC, then tap **Try again**. |
| **Your PC is shutting down or signing out** | Windows shut down, restarted or signed out while the PC streamed. | Tap **Try again** once the PC is on, someone has signed in, and EternalMonitor is open. |
| **Your PC is already streaming to another device** | Only one iPad can connect at a time. | Disconnect the other iPad first, then tap **Try again**. |
| **Your PC is updating EternalMonitor** | The PC is installing a new version. | Wait. With **Reconnect automatically** on, the iPad connects again by itself. Otherwise tap **Try again** once EternalMonitor has opened on the PC. |
| **Your PC hasn't come back from its update yet** | The update is taking longer than expected. | Check that EternalMonitor opened again on the PC. Windows may be waiting for you to click **Yes** there. Then tap **Try again**. |
| **This iPad app is older than EternalMonitor on your PC, so they can't connect. Update the iPad app: open the App Store and tap Update.** | The two apps are different versions and can't connect. A TestFlight build says TestFlight instead of the App Store. | Tap **Open App Store** or **Open TestFlight**, then **Update**. Connect again. |
| **EternalMonitor on your PC is older than this iPad app, so they can't connect. Update EternalMonitor on your PC: click Update now on the PC, or download it from eternalmonitor.dev.** | The two apps are different versions and can't connect. | On the PC, the window says **Update this PC to connect your iPad**. Click **Update now**. If the button says **Check for updates** instead, click it, then click **Update now** when it appears. If no update is found, click **Download from the website** and run the installer. |
| **This app and EternalMonitor on your PC are different versions. Update both, then try again.** | The two apps can't connect. | Install matching versions on both, then connect again. |
| **A new version is ready in TestFlight** | A newer iPad app is available. TestFlight builds only. | Tap **Open TestFlight**, then **Update**. |
| **A new version of EternalMonitor is ready** | A newer TestFlight build is available, and updating is recommended. | Tap **Open TestFlight**, then **Update**. **Later** asks again in three days. |
| **Apple Pencil can't draw on this PC. Update EternalMonitor on the PC; Windows 10 needs version 1809 or later.** | The PC has an older EternalMonitor, or Windows 10 older than version 1809. | Update EternalMonitor on the PC, and update Windows. |
| **That QR code isn't from EternalMonitor. Scan the code shown on the PC’s Stream page.** or **That QR code couldn't be read. Try again, or type the address instead.** | The camera read a different code, or couldn't read it. | Scan the code from **QR code** on the PC's Stream page, or type the address instead. |

### Messages on the PC

| What the PC window says | What it means | What to do |
| --- | --- | --- |
| **Streaming is off** | EternalMonitor isn't accepting iPads right now. | Click **Start streaming**. |
| **No network found. Connect this PC to Wi-Fi or Ethernet, or use a USB cable.** under **Address** | The PC isn't connected to Wi-Fi or Ethernet. | Connect the PC to your network, or use a USB cable. |
| **Your iPad is plugged in, but Apple Devices is not running** | Windows can only reach the iPad over the cable while Apple Devices is open. | Click **Open Apple Devices** and leave it open. It can stay minimized. |
| **Your iPad is plugged in, but Apple Devices is not installed** | Apple's free Apple Devices app is missing. | Click **Get Apple Devices**, install it from the Microsoft Store, open it and leave it open. |
| **Video is using the processor instead of the graphics card** | The graphics card couldn't encode the video, so the picture may lag and the PC may run hot. | If the message has **Use recommended settings**, click it. Otherwise update the graphics driver from NVIDIA, AMD or Intel, then click **Restart**. Some graphics cards can't encode video at all. |
| **The second screen couldn't start, so your main screen is mirrored** | The iPad couldn't become a second screen, so it shows your main screen instead. The line below the title says why. | **Windows' display driver stopped responding. Restart the PC to use the second screen.** Restart Windows; this message has no button. **The second screen isn't installed…** or **Part of the EternalMonitor install is missing or blocked…** Click **Download installer**, run EternalMonitor-Setup.exe, then click **Try again**. **Windows didn't add the second screen in time…** Click **Try again**. If it keeps happening, run EternalMonitor-Setup.exe again. When the line ends with **EternalMonitor also tries again by itself later.**, EternalMonitor remembers the failure on this PC, even after it closes, so iPads that connect get your main screen right away. It tries the second screen again by itself when an iPad connects after a wait of an hour at first, growing to a week if it keeps failing. After a graphics driver, Windows or EternalMonitor update, it tries again the next time it opens. Click **Try again** to try now. |
| **Streaming to … is paused** | Your iPad is connected, but Windows stopped sharing the screen. The message above it on the Stream page says why. The iPad keeps the last picture. | Follow that message. The picture comes back by itself once Windows allows it. |
| **Your PC is showing the lock screen or a permission prompt** | Windows hides the screen from apps while it's locked or asking for permission. The iPad keeps the last picture. | Unlock the PC or answer the prompt. The picture comes back by itself. |
| **Windows is changing the display** | The resolution changed, or a full-screen game or app started. | Wait. The picture comes back by itself. |
| **Windows won't share this screen from the graphics card EternalMonitor uses** | On PCs with two graphics chips, often laptops, Windows only shares the screen from the chip it's connected to. | Open Windows **Settings**, **System**, **Display**, **Graphics**, choose EternalMonitor and pick the graphics card your screen is connected to (on a laptop, usually **Power saving**). Quit EternalMonitor and open it again. |
| **Another app is recording or sharing your screen** | Windows lets only a few apps capture the screen at once. | Close the screen recorder or meeting app. The picture comes back by itself. |
| **This Windows session is disconnected** | A Remote Desktop session disconnected, so there's no screen to share. | Sign in at the PC itself. |
| **Restart the stream to apply your changes** | Some display and video settings only apply when the stream restarts. | Click **Restart now**. The iPad reconnects by itself. |
| **Update the iPad app to connect** | The iPad app is older than EternalMonitor on the PC. | On the iPad, update EternalMonitor in the App Store, or in TestFlight if you're in the beta. |
| **Update this PC to connect your iPad** | EternalMonitor on the PC is older than the iPad app. | Click **Update now**. If the button says **Check for updates** instead, the PC doesn't know about the new version yet: click it, then click **Update now** when it appears. If it still finds nothing, click **Download from the website** and run the installer. |
| **EternalMonitor … is ready** | A new version is ready, and updating is recommended. | Click **Update now**, as on the banner. **Later** asks again in three days. |
| **Your iPad app is out of date** | The connected iPad has an app older than 0.3.2. It still works. | Update EternalMonitor on the iPad in the App Store or, for beta builds, in TestFlight. |
| **EternalMonitor … for Windows is available** | A Windows update is ready. | Choose **Update after streaming** to finish your session first, or **Update now** when idle. |
| **EternalMonitor update queued on this PC** | The update is waiting for the stream to end. | Choose **Cancel** to remove it or **Stop and update** to end the stream now. Windows will ask for permission to install. |
| **The update did not finish** | The update couldn't download or install. You still have the old version. | Click **Try again**. If it fails again, click **Download from the website** and run the installer. |
| **EternalMonitor could not start** or **EternalMonitor stopped unexpectedly** | The app hit an error. The message names it and the log file. | Open EternalMonitor again; after a failed start it tries another way to draw its window. Update the graphics driver. If it happens again, send the log file it names, from `%APPDATA%\EternalMonitor\logs`, through the feedback form. |
| **Audio unavailable: …. Video continues. Turn Stream PC audio off and on to retry.** (… is the reason) | The PC's sound couldn't be captured. Video keeps working. | Turn **Stream PC audio** off and on again on the **Stream** page. |

### Messages from Windows, and problems without a message

| What you see | What it means | What to do |
| --- | --- | --- |
| **Windows protected your PC** when installing | Windows doesn't know the installer's signature yet. | Click **More info**, then **Run anyway**, for a file you downloaded from eternalmonitor.dev. |
| **Windows Security Alert** about EternalMonitor (Windows 10) | Windows Firewall is asking whether EternalMonitor may use the network. | Tick **Private networks** and click **Allow access**. |
| **Windows Security**: **Do you want to allow public and private networks to access this app?** (Windows 11) | Windows Firewall is asking whether EternalMonitor may use the network. The prompt has only **Allow** and **Cancel**. | Click **Allow**. If you clicked **Cancel** and the iPad can't find the PC, run EternalMonitor-Setup.exe again. |
| The iPad never connects over USB | Usually Apple Devices is closed, the iPad isn't trusted, or the cable only charges. Apple Devices also needs Windows 10 version 22H2 (build 19045) or Windows 11. | Open Apple Devices on the PC and leave it open. Unlock the iPad, tap **Trust**, and try another cable. Then unplug and plug in again. |
| The picture stutters or freezes on Wi-Fi | The Wi-Fi is losing data or is too slow. | Move closer to the router or use a 5 GHz network. Connect the PC to the router with a network cable, or use USB. |
| The second screen is small and blurry | Windows started it at a low resolution. | See [Known issues](https://eternalmonitor.dev/known-issues.html#second-screen-small). |

**Using a VPN such as Tailscale?** In the PC window, open **Settings** and,
under **Advanced**, set **Packet size** to **1200**.

**Start over with pairing.** On the iPad, tap **Forget paired PCs** in the
app's settings. On the PC, **Forget all iPads** in **Settings** makes every
iPad pair again.

## Getting help

In the PC window, open **Performance** and click **Copy logs**. Paste the
result into a [bug report on GitHub](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)
or an email to [hello@sideband.studio](mailto:hello@sideband.studio).
Say what you tried, what you saw, your iPad model, and whether you used Wi-Fi or
USB. On iPad, open **Settings → Support → Diagnostics**, then **Export diagnostics**
for a text file or **Copy diagnostics**. Include both reports when possible.
If you can't attach the report, copy the **Support ID** from the same screen into your message.

Reports include Windows build, CPU, GPU and driver details; iPad hardware,
iPadOS and app build; encoder/decoder setup, connection events and periodic
stream statistics. Each side records its own device information. Matching
session IDs and timestamps help compare the reports without changing the
wire protocol. Logs survive app restarts and rotate automatically. Windows
keeps three files up to 2 MiB each; iPad keeps three up to 1 MiB each.

Pairing codes and tokens are redacted from saved support logs and exports.
Reports still contain PC/device names and local network addresses. Review
them before posting publicly. Keep the QR code private because anyone who
scans it can connect.

Pairing keeps other people on your network from connecting, but the stream
itself is not encrypted. Use EternalMonitor on networks you trust, such as
your home Wi-Fi.

### Automatic diagnostics

Configured releases send device information, errors and stream statistics to EternalMonitor support automatically. After a timeout, the iPad can report whether it found the PC and whether the address was on the same network. After a Windows update, the PC can report when the iPad first confirms it received video. Windows Settings and iPad Settings → Support → Diagnostics show the current upload state and an automatic sharing control. Offline events retry after reconnection or relaunch. Graphics card and display names and network addresses may be included. From 0.3.4, Windows uploads remove the PC's name, the Windows user name, the user folder in file paths, the iPad's name and audio device names, keeping only each audio device's kind, such as headphones, and iPad uploads remove the PC's name; earlier versions include them. Pairing credentials, screen frames and audio are excluded. Manual exports remain available.

Uploads use encrypted HTTPS. Support history is retained for up to 30 days and may be removed sooner when storage limits are reached. Deleted or expired diagnostics can remain in daily backups for up to 7 more days. Disabling sharing clears pending uploads; diagnostics already sent expire under the retention policy. To have your diagnostics deleted, first turn sharing off on each device, because queued uploads retry. Then email hello@sideband.studio with each device's ID; the PC and the iPad each have their own. On Windows, open Settings and, under **Automatically share diagnostics**, write down the 32-character value after `installation_id=`, or use **Send feedback** → **Copy with logs**, which includes it. On iPad, copy the Support ID in Settings → Support → Diagnostics in versions that show it; otherwise use **Copy diagnostics** and send that. The [privacy notice](https://eternalmonitor.dev/privacy.html) covers what is sent and why. Existing releases require an update to enable uploads.
