---
title: What a message means
description: Every EternalMonitor error and status message on Windows, iPad, and iPhone, what each one means, and what to do next.
keywords: eternalmonitor error messages, troubleshooting messages, ipad messages, pc messages, windows security alert
---

Find the exact message you see on your computer, iPad, or iPhone to learn what it means and what to do next.

Some app messages use a curly apostrophe (`’`), so search with fewer words if a full search finds nothing. For problems without a message, see [Fix a problem](fix-a-problem.md).

## On the computer

### Streaming is off

EternalMonitor isn't accepting connections right now. Click **Start streaming**.

### No network found. Connect this PC to Wi-Fi or Ethernet, or use a USB cable.

Stable only, shown under **Address**. Your PC isn't connected to Wi-Fi or Ethernet. Connect your PC to your network, or use a USB cable.

### This PC isn't on a network

Beta only. Your PC isn't connected to Wi-Fi or Ethernet. Connect your PC to your network, or use a USB cable.

### Your iPad is plugged in, but Apple Devices is not running

Stable only. Windows can reach your iPad over a cable only while **Apple Devices** is open. Click **Open Apple Devices** and leave it open, even minimized.

### Your iPad is plugged in, but Apple Devices is not installed

Stable only. Apple's free **Apple Devices** app is missing. Click **Get Apple Devices**, install it from the Microsoft Store, open it, and leave it open.

### Sorry, the cable didn't connect

Beta only. Your PC couldn't reach your iPad over the cable by itself. Click **Install**, or **Use Apple Devices** if you have it. Click **Use Wi-Fi** to keep going without the cable.

### Windows is still getting ready for your iPad

Beta only. Windows sets up a new iPad the first time and downloads what it needs from the internet. Connect your PC to the internet and wait a few minutes, or use Wi-Fi meanwhile.

### Unplug the cable and plug it in again.

Beta only. Windows stopped reaching your iPad over the cable. Unplug the USB cable and plug it back in.

### Apple Devices can't see your iPad.

Beta only. **Apple Devices** can't see your iPad while EternalMonitor uses it as a second screen. Click **Let Apple Devices use it** when you want to use Apple Devices.

### Video is using the processor instead of the graphics card

Your graphics card couldn't encode the video, so the picture may lag and your PC may run hot. Click **Use recommended settings** if shown, or update your NVIDIA, AMD, or Intel graphics driver and click **Restart**. Some graphics cards can't encode video at all.

### The second screen couldn't start, so your main screen is mirrored

Stable only. Your iPad couldn't become a second screen, so it mirrors your main screen instead. Follow the line below the title:

- **Windows' display driver stopped responding. Restart the PC to use the second screen.** Restart Windows.
- **The second screen isn't installed…** or **Part of the EternalMonitor install is missing or blocked…** Click **Download installer**, run `EternalMonitor-Setup.exe`, then click **Try again**.
- **Windows didn't add the second screen in time…** Click **Try again**. If it keeps happening, run `EternalMonitor-Setup.exe` again.

If the line ends with **EternalMonitor also tries again by itself later.**, EternalMonitor waits before retrying, from an hour up to a week, or until a driver, Windows, or EternalMonitor update. Click **Try again** to test it now.

### The second screen didn't start

Beta only. Your iPad couldn't become a second screen, so it mirrors your main screen instead. Check **What happened**:

- **Windows' display driver stopped responding. Restart the PC to use the second screen.** Restart Windows.
- **The second screen isn't installed…** or **Part of the EternalMonitor install is missing or blocked…** Click **Download installer**, run `EternalMonitor-Setup.exe`, then click **Fix it**.
- **Windows didn't add the second screen in time…** Click **Fix it**. If it keeps happening, run `EternalMonitor-Setup.exe` again.

If the line ends with **EternalMonitor also tries again by itself later.**, EternalMonitor waits before retrying, from an hour up to a week, or until a driver, Windows, or EternalMonitor update. Click **Fix it** to try now.

### The picture keeps freezing

Beta only. The picture stopped several times within a minute. Click **Fix it** so EternalMonitor can try common fixes one at a time and tell you what it changed.

### Streaming to … is paused

Stable only. Your iPad is connected, but Windows stopped sharing the screen while the iPad holds the last picture. Follow the message above it on the **Stream** page, and the picture returns once Windows allows it.

### Paused

Beta only. Your iPad is connected, but Windows stopped sharing the screen while the iPad holds the last picture. Follow the message at the top of the window, and the picture returns once Windows allows it.

### Your PC is showing the lock screen or a permission prompt

Windows hides the screen from apps while it is locked or showing a permission prompt, so the iPad holds the last picture. Unlock your PC or answer the prompt, and the picture comes back by itself.

### Windows is changing the display

The screen resolution changed, or a full-screen game or app opened. Wait a moment and the picture comes back by itself.

### Windows won't share this screen from the graphics card EternalMonitor uses

On PCs with two graphics chips, often laptops, Windows shares the screen only from the chip connected to that display. Open Windows **Settings**, **System**, **Display**, **Graphics**, choose EternalMonitor, and pick the graphics card connected to your screen, usually **Power saving**. Quit and reopen EternalMonitor.

### Another app is recording or sharing your screen

Windows allows only a few apps to capture the screen at the same time. Close your screen recorder or meeting app, and the picture comes back by itself.

### This Windows session is disconnected

A Remote Desktop session disconnected, leaving no screen to share. Sign in at the PC itself.

### Restart the stream to apply your changes

Stable only. Some display and video settings take effect only after the stream restarts. Click **Restart now**, and your iPad reconnects by itself.

### Restart the stream to use your changes

Beta only. Some settings under **Advanced** take effect only after the stream restarts. Click **Restart now**, and your iPad reconnects by itself.

### Update the iPad app to connect

Your iPad app is older than EternalMonitor on your PC. Update EternalMonitor on your iPad in the App Store, or in TestFlight if you use the Beta.

### Update this PC to connect your iPad

EternalMonitor on your PC is older than your iPad app. Click **Update now**, or click **Check for updates** first and then **Update now**. If no update appears, click **Download from the website** and run the installer.

### EternalMonitor … is ready

Stable only. A new version is ready and recommended. Click **Update now**, or click **Later** to be asked again in three days.

### Your iPad app is out of date

Your connected iPad runs an older version of EternalMonitor, though it still works. Update EternalMonitor on your iPad in the App Store or TestFlight.

### EternalMonitor … for Windows is available

Stable only. A Windows update is ready. Click **Update after streaming** to finish your session first, or **Update now** when idle.

### EternalMonitor update queued on this PC

Stable only. An update is waiting for your stream to end. Click **Stop and update** to install now, or **Cancel** to drop it.

### The update did not finish

Stable only. The update couldn't download or install, so your old version stays in place. Click **Try again**, or click **Download from the website** and run the installer.

### … is ready or A new Beta is ready

Beta only, shown with EternalMonitor and the version number, or as **A new Beta is ready**. A PC update is ready, and **What's new** shows what changed. Click **Update now**, or click **When I'm done** to finish your session first.

### It updates when you disconnect

Beta only. An update is queued until your iPad disconnects. Keep working as long as you want, click **Do it now** to update right away, or click **Cancel** to drop it.

### Not updated. Windows needs a Yes

Beta only. Windows asked for permission and didn't get it, so nothing changed. Click **Try again**, then click **Yes** when Windows asks.

### The download didn't come through or The update couldn't start

Beta only. The update didn't start and nothing changed. Check your internet connection and click **Try again**, or click **Download from the website** and run the installer.

### The update was stopped halfway or Setup couldn't finish

Beta only. Some files may be updated and others old. Click **Update again**, or click **Download from the website** and run the installer.

### Updated, but the second screen needs a repair

Beta only. The new version installed, but Setup couldn't repair the display driver. Click **Fix it**.

### EternalMonitor could not start or EternalMonitor stopped unexpectedly

The app hit an error and names the error and log file. Reopen EternalMonitor and update your graphics driver; after a failed start, it tries another way to draw its window. If it keeps happening, send the named log file from `%APPDATA%\EternalMonitor\logs` through the feedback form.

### Audio unavailable: …. Video continues. Turn Stream PC audio off and on to retry.

Stable only; the message names the reason. Windows couldn't capture your PC's sound, though video keeps working. Turn **Stream PC audio** off and back on from the **Stream** page.

### The sound stopped working. Turn PC audio off and on to try again.

Beta only. Windows couldn't capture your PC's sound, though video keeps working. Open **Settings**, then **Advanced**, and turn **PC audio** off and back on, or click **Sound on iPad** twice.

### Windows protected your PC

Shown by Windows when installing a newly downloaded file. The installer is signed by **Ali Younes**, though Windows can still show this screen for a new download. If you downloaded it from `eternalmonitor.dev`, click **More info**, then **Run anyway**.

### Windows Security Alert

Shown by Windows 10 when Windows Firewall asks if EternalMonitor may use your network. Tick **Private networks** and click **Allow access**.

### Windows Security: Do you want to allow public and private networks to access this app?

Shown by Windows 11 when Windows Firewall asks if EternalMonitor may use your network. Click **Allow**. If you clicked **Cancel** and your iPad can't find your PC, run `EternalMonitor-Setup.exe` again.

## On the iPad or iPhone

### No PCs found. Check that EternalMonitor is open on the PC and both are on the same Wi-Fi, not a guest network. Or type the Address shown on the PC.

Stable only. Your iPad looked on the network and no PC running EternalMonitor answered. Make sure EternalMonitor is open on your PC and both devices share the same Wi-Fi, not a guest network, then tap **Search again** or type the **Address** from the PC window.

### Open EternalMonitor on your PC

Beta only. Your iPad looked on the network and no PC running EternalMonitor answered, though it keeps looking. Make sure EternalMonitor is open on your PC and both devices share the same Wi-Fi, not a guest network, or tap **Scan the code**, **Use a cable**, or **Type an address**.

### EternalMonitor can't look for PCs

Stable only. Your iPad isn't allowed to search your local network. Tap **Open Settings** and turn on **Local Network**, or open **Settings**, **Privacy & Security**, **Local Network** and turn on **EternalMonitor**. Then tap **Search again** or use a USB cable.

### One switch is off

Beta only. Your iPad isn't allowed to use your local network, so it can't find or reach your PC over Wi-Fi. Tap **Open Settings** and turn on **Local Network**, or open **Settings**, **Privacy & Security**, **Local Network** and turn on **EternalMonitor**. Then return to the app or use a USB cable.

### Couldn't search for PCs

Stable only. Searching for PCs failed for a reason other than Local Network access. Tap **Search again**, scan the QR code, or type the **Address** shown on your PC. If it keeps failing, turn on **Local Network** for EternalMonitor in iPad Settings.

### Couldn't get its address. Type the Address shown on the PC.

Stable only, shown under a found PC. Your iPad saw the PC's name but not its address. Type the **Address** shown in the PC window and tap **Connect to PC**.

### We can't get its address. Scan the code it shows instead.

Beta only, shown under a found PC. Your iPad saw the PC's name but not its address. Scan the QR code in the PC window, or type the **Address** from **Settings**, **Advanced** on your PC.

### Your PC didn't answer

Stable only. Your iPad received no reply. Wake your PC, check that **Stream** says **Ready for your iPad**, join the same network, open **Check connection** on your PC, and tap **Try again**.

### Your PC isn't answering

Beta only. Your iPad received no reply where your PC was. Wake your PC and make sure EternalMonitor is open. With **Connect by itself** on, a paired iPad reconnects once your PC is back, or tap **Try again**.

### We can't reach that PC

Beta only. Nothing answered at the address you typed. Check the **Address** on your PC under **Settings**, **Advanced**, and confirm EternalMonitor is open.

### Your PC answered, but no picture arrived

Stable only. Your iPad didn't get a complete picture. On your PC's **Stream** page, switch from Second screen to **Mirror my screen**, or click **Restart** if already mirroring, then tap **Try again** on your iPad.

### Your PC answered, but no picture came

Beta only. Your iPad didn't get a complete picture. On your PC, switch from Second screen to **Mirror**, or open **Settings**, **Advanced**, and click **Restart** next to **Streaming** if already mirroring, then tap **Try again**. If it happens again, close and reopen EternalMonitor on your PC.

### Your PC can't share its screen yet or The second screen didn't start

Beta only. On PCs with two graphics chips, often laptops, Windows shares the screen only from the chip connected to that display. Check EternalMonitor on your PC for steps to pick the other graphics card.

### That looks like the pairing code, not the PC's address

Stable only. You typed a six-digit code into the address box. Enter the **Address** from the PC window, such as `192.168.1.20`. The iPad asks for the pairing code after connecting.

### That's the code, not the address

Beta only. You typed a six-digit code into the address box. Enter the **Address** from your PC, such as `192.168.1.20`. The iPad asks for the code after connecting.

### That looks like your router's address, not your PC's

Stable only. Nothing answered at an address ending in `.1`, which is usually your Wi-Fi router. Type the **Address** shown in the PC window instead.

### That looks like your router

Beta only. Nothing answered at an address ending in `.1`, which is usually your Wi-Fi router. Type the **Address** shown in the PC window instead.

### That address doesn't look right

Stable only. Your iPad couldn't find a device at that address. Type the **Address** exactly as shown in the PC window.

### We can't find that address

Beta only. Your iPad couldn't find a device at that address. Type the **Address** exactly as shown in the PC window.

### We found your PC, but it didn't answer

Stable only. Your PC appeared on the same network at that address, but didn't reply. On your PC, open **Stream**, click **Check connection**, look for a firewall warning, and try again.

### Your PC is on, but it isn't answering

Beta only. Your PC appeared on the same network at that address, but didn't reply. Click **Fix it** if the PC window shows a firewall warning, or click **Help**, then **Check connection**, and try again.

### Check the network first

Stable only. That address looks like a different network and your iPad didn't find your PC. Join your PC's Wi-Fi network and scan the QR code on **Stream**.

### You're on a different Wi-Fi or That PC is on a different network

Beta only. Your PC's address belongs to a different network than your iPad's. Join your PC's network, then return to EternalMonitor.

### Your iPad is offline

Stable only. Your iPad has no network connection. Connect to Wi-Fi or use a USB cable.

### This iPad isn't on Wi-Fi

Beta only. Your iPad has no Wi-Fi connection, or is using mobile data, which can't reach a PC on your home network. Connect to Wi-Fi or use a USB cable.

### Check the network connection

Stable only. Your iPad couldn't reach that address. Check your PC's **Address** and make sure both devices are on the same network.

### Your PC didn't answer over USB

Stable only. The cable connection failed. Unlock your iPad, tap **Trust** if asked, and check that your iPad appears in **Apple Devices** on your PC.

### The cable isn't working yet

Beta only. The cable connection failed. Open EternalMonitor on your PC, unlock your iPad and tap **Trust** if asked, then unplug the cable and plug it back in.

### Local Network is turned off for EternalMonitor

Stable only. Local Network access is off for EternalMonitor on your iPad, blocking Wi-Fi connections. Tap **Open Settings** and turn on **Local Network**, or open **Settings**, **Privacy & Security**, **Local Network** and turn on **EternalMonitor**. Then tap **Try again**, or use a USB cable.

### Couldn't connect to your PC

Stable only. The connection failed for another reason. Make sure EternalMonitor is open on your PC and both devices share the same Wi-Fi, then tap **Try again**.

### We couldn't connect

Beta only. The connection failed for another reason. Make sure EternalMonitor is open on your PC and both devices share the same Wi-Fi, then tap **Try again**.

### This iPad couldn't start the connection

Stable only. Something on your iPad didn't start properly. Close EternalMonitor on your iPad and open it again.

### Something went wrong on this iPad

Beta only. Something on your iPad didn't start properly. Close EternalMonitor on your iPad and open it again.

### Pair with your PC

Stable only. This is your first Wi-Fi connection to this PC. Type the six-digit **Pairing code** from the PC window and tap **Pair iPad**.

### That code didn’t match. Check the PC and try again.

Stable only. The code you entered doesn't match the current code on your PC; clicking **New code** changes it. Type the six digits shown on your PC right now.

### That isn't the code. Try again.

Beta only. The code you entered doesn't match the current code on your PC; clicking **New code** changes it. Type the six digits shown on your PC right now.

### Too many attempts. Wait before trying again.

Stable only. Your PC blocks codes from one iPad for a minute after five wrong guesses, and pauses code pairing for ten minutes while changing the code after ten wrong guesses across all devices. Wait for the countdown and try again, or scan the QR code, use a USB cable, or click **Resume code pairing** on your PC and type the new code.

### Too many tries. Try again in … s.

Beta only. Your PC blocks codes from one iPad for a minute after five wrong guesses, and pauses code pairing for ten minutes while changing the code after ten wrong guesses across all devices. Wait for the countdown and try again. If your PC says **Too many wrong codes**, scan the QR code, use a USB cable, or click **Show a new code** on your PC and type that one.

### Lost the connection to your PC

Stable only. Your PC stopped responding during the stream because it may have slept, closed EternalMonitor, or lost its network. Wake your PC, check that EternalMonitor is open, and tap **Try again**.

### Lost your PC. Checking why

Beta only. Your PC stopped responding during the stream and your iPad is checking what happened. Wait a moment for the next message.

### Reconnecting to your PC…

Stable only. Your iPad is trying to restore the stream by itself. Keep EternalMonitor open on your PC and wait.

### Couldn't reconnect to your PC

Stable only. Every automatic reconnect attempt failed. Check that your PC is awake and EternalMonitor is open, then tap **Try again**.

### The connection over the cable stopped

Stable only. The USB connection dropped after starting. Keep EternalMonitor and **Apple Devices** open on your PC, unlock your iPad, then unplug the cable and plug it back in.

### The USB cable was disconnected

Stable only. The cable came out or your PC lost it. Plug the cable back in and your iPad reconnects by itself.

### The cable came out

Beta only. The cable came out or your PC lost it. Plug the cable back in and your iPad reconnects by itself.

### USB connections were turned off

Stable only. **Allow USB connections** is turned off in the iPad app's settings. Turn **Allow USB connections** back on to use the cable again.

### The cable is turned off

Beta only. **Connect by cable** is turned off in the iPad app's settings under **Advanced**. Tap **Use a cable** to turn it back on.

### Your PC ended the session

Stable only. Someone clicked **Stop**, changed a setting that restarts the stream, or closed EternalMonitor on your PC. Tap **Try again** once your PC says **Ready for your iPad**.

### It was stopped on your PC

Beta only. Someone clicked **Disconnect** or **Stop**, or closed EternalMonitor on your PC. Tap **Try again** once your PC says **Ready for your iPad**. Over a cable, click **Connect again** on your PC or unplug and replug the cable.

### Your PC isn't sharing its screen

Beta only. EternalMonitor is open on your PC, but streaming is turned off. Click **Start streaming** on your PC and your iPad connects by itself.

### Your PC had to stop sharing its screen

Beta only. Your PC hit an error while streaming, named on the line below. Start streaming again on your PC and your iPad connects by itself.

### The connection to your PC ended

Stable only. The connection dropped, such as during a Wi-Fi stall, an error, or a host restart. Tap **Try again**. With **Reconnect automatically** on, your iPad retries by itself first.

### The connection ended

Beta only. The connection dropped, such as during a Wi-Fi stall or a host restart. Tap **Try again**. With **Connect by itself** on, your iPad retries by itself first.

### Your PC went to sleep

Windows put your PC to sleep while streaming. Wake your PC, then tap **Try again**. With **Connect by itself** on in the Beta, your iPad reconnects by itself.

### Your PC is shutting down or signing out

Stable only. Windows shut down, restarted, or signed out while streaming. Turn your PC on, sign in, open EternalMonitor, and tap **Try again**.

### Your PC is shutting down

Beta only. Windows shut down, restarted, or signed out while streaming. Turn your PC on, sign in, open EternalMonitor, and let your iPad reconnect or tap **Try again**.

### Your PC is already streaming to another device

Stable only. Only one iPad can connect at a time. Disconnect the other iPad first, then tap **Try again**.

### Your PC is busy with another screen

Beta only. Only one iPad can connect at a time. Disconnect the other iPad first, then tap **Try again**.

### Your PC is updating EternalMonitor

Your PC is installing an update. Wait for it to finish. With automatic reconnect on, your iPad connects by itself, or tap **Try again** once EternalMonitor reopens on your PC.

### Your PC hasn't come back from its update yet

Stable only. The update is taking longer than expected. Check your PC to make sure EternalMonitor reopened and Windows isn't waiting for you to click **Yes**, then tap **Try again**.

### Your PC isn't back from its update yet

Beta only. The update is taking longer than expected. Check your PC to make sure EternalMonitor reopened and Windows isn't waiting for you to click **Yes**, then tap **Try again**.

### This iPad app is older than EternalMonitor on your PC, so they can't connect. Update the iPad app: open the App Store and tap Update.

Stable only; TestFlight builds name TestFlight instead of the App Store. Your iPad app is too old for the PC version. Tap **Open App Store** or **Open TestFlight**, tap **Update**, and connect again.

### This app needs an update

Beta only. Your iPad app is older than EternalMonitor on your PC, so they can't connect. Tap **Open the App Store** or **Open TestFlight**, tap **Update**, and connect again.

### EternalMonitor on your PC is older than this iPad app, so they can't connect. Update EternalMonitor on your PC: click Update now on the PC, or download it from eternalmonitor.dev.

Stable only. Your PC app is too old for your iPad app. On your PC, click **Update now**, or click **Check for updates** and then **Update now**. If no update appears, click **Download from the website** and run the installer.

### Your PC needs an update

Beta only. EternalMonitor on your PC is older than your iPad app, so they can't connect. On your PC, click **Update now**, or click **Check for updates** and then **Update now**. If no update appears, click **Download from the website** and run the installer.

### This app and EternalMonitor on your PC are different versions. Update both, then try again.

The two apps are incompatible versions and can't connect. Install matching versions on both devices and connect again.

### A new version is ready in TestFlight

TestFlight builds only. A newer iPad or iPhone Beta is available. Tap **Open TestFlight**, then **Update**.

### A new version of EternalMonitor is ready

TestFlight builds only. A newer TestFlight build is available and recommended. Tap **Open TestFlight**, then **Update**, or tap **Later** to be asked again in three days.

### Apple Pencil can't draw on this PC. Update EternalMonitor on the PC; Windows 10 needs version 1809 or later.

Your PC runs an older EternalMonitor or a Windows 10 version before 1809. Update EternalMonitor on your PC and update Windows.

### That QR code isn't from EternalMonitor. Scan the code shown on the PC’s Stream page. or That QR code couldn't be read. Try again, or type the address instead.

Stable only. Your camera read a different code or couldn't read it. Scan the code from **QR code** on your PC's **Stream** page, or type the address instead.

### That code isn't from EternalMonitor. Scan the one your PC shows. or That code couldn't be read. Scan it again, or type the address.

Beta only. Your camera read a different code or couldn't read it. Scan the code in the PC window, or type the address instead.
