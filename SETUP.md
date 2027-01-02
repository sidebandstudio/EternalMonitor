# Set up EternalMonitor

EternalMonitor turns your iPad into a screen for your Windows PC. You can
mirror your PC's screen, or add the iPad as a second screen next to your
monitor. Touch, Apple Pencil and a keyboard on the iPad control the PC.

Setup takes about 10 minutes. You install one app on the PC and one on the
iPad. Then you connect them over Wi-Fi or with a USB cable.

Started on your iPad or iPhone? If you see the handwritten greeting, tap
**Get started**. Choose **Get it on my computer** to copy or share the
download link. If you started a search, tap the back arrow to return to
setup. Once EternalMonitor is open on both devices, tap **Find my computer**.

## What you need

- A 64-bit PC with Windows 10 version 1809 or later, or Windows 11. Mirroring
  works on Windows 10. Second screen is made for Windows 11 and works on some
  Windows 10 PCs. If it doesn't on yours, write to us and we'll help.
- An NVIDIA, AMD or Intel graphics card. Without one that can encode video,
  the picture uses the processor and may lag.
- An iPad with iPadOS 17 or later.
- **For Wi-Fi:** the PC and iPad on the same home or office network. Guest
  networks usually block devices from seeing each other.
- **For USB:** a USB cable that carries data. The cable that came with your
  iPad works. Some cheap cables only charge.
  The first time, the PC needs the internet, so Windows can get ready for your
  iPad.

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
5. Setup opens in your Windows language. You can choose another one in the
   corner; EternalMonitor opens in the same language. Click **Install**. Leave
   **Create a desktop shortcut** ticked if you want an icon on your desktop.
6. If Windows asks **Would you like to install this device software?**, click
   **Install**. This is the driver that lets the iPad be a second screen.
7. When Setup is done, it closes and EternalMonitor opens by itself.

On first launch, the QR code opens the iPad app download. Already installed
it? Click **I have it already** to see the pairing code. You can choose your
language at the top of the window or change it later in **Settings**.

Keep EternalMonitor running while you use the iPad. You can close the window
and keep your iPad connected.

### The small window next to the clock

Click the EternalMonitor icon next to the clock, or double-click it to open the
EternalMonitor window. If the icon is hidden, click the up arrow first. The small
window says how things stand. While your iPad is
connected, switch between **Second screen**, **Mirror** and **Graphics tablet**
there.

<img src="docs/assets/windows-next-to-the-clock.png" width="344" alt="The small window next to the clock shows a connected iPad, with Second screen chosen, and the buttons Open, Disconnect and Quit.">

- **Open** brings the EternalMonitor window back.
- **Disconnect** disconnects the iPad and removes the second screen from
  Windows. This can take a few seconds. Streaming stays on, so you can connect
  again: on Wi-Fi, tap **Try again** or your PC on the iPad. With the cable still
  in, click **Open**, then **Connect again**.
- **Quit** exits EternalMonitor. To exit every time you close the window,
  turn off **Keep running when I close the window** in **Settings**.

If Windows still shows an extra monitor after you disconnect, click **Quit** and
open EternalMonitor again. Both remove what is left.

To open it later, use the desktop shortcut or search for **EternalMonitor** in
the Start menu. To have it open whenever you sign in to Windows, go to
**Settings** in the EternalMonitor window and turn on **Open when Windows
starts**.

## Step 2: Install EternalMonitor on your iPad

The first time you open EternalMonitor on the PC, it shows a code for this step.
Point the iPad's camera at it, or:

1. On your iPad, open [EternalMonitor on the App Store](https://apps.apple.com/app/id6774838098).
2. Tap **Get**, then **Open**.

To try beta versions instead, choose **Beta** under that code, or install
**TestFlight** and open the
[EternalMonitor beta invite](https://testflight.apple.com/join/ppc9QfXc)
on your iPad. Tap **Accept**, then **Install**.

## Step 3: Connect over Wi-Fi

1. Make sure the PC and iPad are on the same network, and EternalMonitor is
   open on the PC.
2. Open EternalMonitor on the iPad. If you see **Get started**, tap it.
   Tap **Find my computer**. When iPadOS asks
   whether EternalMonitor can **find and connect to devices on your local
   network**, tap **Allow**. Without this, the iPad cannot see your PC.
   You can change the language on the welcome screen or later in **Settings**.
3. Tap your PC. The iPad finds it by itself. If the iPad finds nothing, tap
   **It's already open there** for what to check. If your PC isn't there, tap
   **It isn't here** for the other ways to connect:
   - **Scan the code.** On the iPad, tap **Scan the code**, allow the
     camera, and point it at the code in the PC window. If the PC still shows
     the code for the app, click **I have it already** first.
   - **Use a cable.** See Step 4.
   - **Type an address.** On the PC, open **Settings**, click **Advanced** and
     find **Address** under **Network**. In 0.3.x it's on the **Stream** page,
     under **Connect an iPad**. Type it into the iPad, then tap **Connect**.
4. The first time, the iPad asks for the six-digit code from the PC window.
   Type it; it goes by itself with the last digit. Scanning the QR code skips
   this step. You only do this once; after that the iPad remembers your PC.

Your PC now appears on the iPad, and the PC window shows your iPad next to your
screen. The first time, it asks whether to open EternalMonitor when Windows
starts.

The next time you open EternalMonitor, it connects to the same PC by itself.
Turn off **Connect by itself** in the app's settings to choose each time.

To give your PC a name of its own, such as "Main PC", click the pencil under its
picture in the PC window. Your iPad shows that name, and other devices on your
network can see it. Windows keeps its own.

If Windows shows a **Windows Security Alert** about EternalMonitor, tick
**Private networks** and click **Allow access**. On Windows 11 the prompt is
titled **Windows Security** and asks **Do you want to allow public and private
networks to access this app?** Click **Allow**. The installer normally sets
this up for you.

## Step 4: Connect with a USB cable (optional)

A cable gives a steadier picture than Wi-Fi and charges the iPad.

1. Open EternalMonitor on the PC, plug the iPad into it and unlock the iPad. After
   the first time the window can stay closed.
2. The first time, the iPad asks **Trust This Computer?** Tap **Trust** and
   enter your iPad passcode.
3. Open EternalMonitor on the iPad. It connects over the cable on its own.
   USB needs no pairing code.

When it works, your PC's screen appears on the iPad, and the PC window says
**Connected by cable**. You can also plug the cable in while you're on Wi-Fi: it
takes over by itself, and the iPad says **Now using the cable**. When you unplug
it, the iPad tries Wi-Fi again if it reconnects automatically and this was the
last computer it used over Wi-Fi.

**If the cable doesn't connect,** the PC says what helps:

- **Windows is still getting ready for your iPad.** This happens the first time
  and needs the internet. Use Wi-Fi meanwhile.
- **Sorry, the cable didn't connect.** Click **Install**. EternalMonitor
  installs Apple's free app Apple Devices from the Microsoft Store and connects
  through it. If you have it already, the button says **Use Apple Devices**.
  Apple Devices needs Windows 10 version 22H2 (build 19045) or Windows 11.
- **Unplug the cable and plug it in again.** Windows itself doesn't get through
  to your iPad any more, and nothing else helps.
- **Apple Devices can't see your iPad.** It can't while your iPad is your second
  screen. To use Apple Devices, click **Let Apple Devices use it**.

If the cable was turned off in the iPad app, tap **It isn't here**, then
**Use a cable**. That switches **Connect by cable** back on in the app's
settings on the iPad.

After **Disconnect** on the iPad, the cable waits for you: tap
**Use the cable**, or unplug it and plug it in again.

## Step 5: Use the iPad as a second screen (optional)

On Windows 11 a new install starts with the iPad as a second screen. On
Windows 10 it starts by mirroring, because second screens don't work on every
PC there. To switch at any time, click **Second screen** or **Mirror** in the PC
window while the iPad is connected. The iPad reconnects by itself after a
moment. This works over Wi-Fi and USB.

- **Move windows onto it:** drag a window past the edge of your main screen.
- **Choose its side:** in the picture of your desk, drag the iPad to where it
  sits, or select it and press the arrow keys. Windows follows, and
  EternalMonitor remembers the side for that iPad.
- For a specific monitor or an uneven desk, turn on **Fine placement** in
  the desk picture on Windows or Mac. Drag the iPad to an exposed edge or
  pick a monitor and a side. The bright line shows where your pointer can
  cross. Click the offset to type it, or select the iPad and use the arrows
  along that edge. Each press moves one Windows pixel or Mac point. Hold
  Shift to move ten. If another monitor blocks part of the edge, the next
  arrow press skips to the next free spot. **Snap to guides** affects
  dragging only.
  **Apply** remembers the position for this device. Choose **Adjust position**
  to edit it later. **Cancel** discards the preview. Turn off **Fine placement**
  to return to the simple layout on the last applied side.
  If the iPad is the only link between two monitors, move it to an outside
  edge first so the monitors touch.
- **Text size** makes everything on the iPad larger or fits more on it.
  **Turn upright** makes it a tall screen.

The extra screen exists only while the iPad is connected. It goes away when you
click **Disconnect**. The iPad then stays disconnected until you connect it
again. On Wi-Fi, tap **Try again** or your PC on the iPad. On a cable, click
**Connect again** on the PC, or plug the cable in again. If you clicked **Stop**
on the PC, click **Start streaming** there first.

You can also switch between **Second screen** and **Mirror** on the iPad,
in the controls over the picture.

With **Mirror** selected on Windows, click the monitor you want in the picture
at the top of the PC window. You can also press **Tab** to reach the monitor
and **Space** to choose it. The choice appears when you have more than one
monitor or when the one you chose is missing.

## Draw with Apple Pencil (optional)

Apple Pencil works as a pen in Windows drawing apps, with pressure and tilt.

1. In the PC window, with the iPad connected, click **iPad settings** and turn on
   **Drawing mode**.
2. The iPad connects again by itself and says that Drawing mode is on. A USB cable
   gives the smoothest strokes.
3. In your drawing app, pick the Windows pen setting. In Clip Studio Paint,
   choose **Preferences**, then **Tablet**, then **Tablet PC**, and set up pen
   pressure there.

In Drawing mode, fingers on the canvas are ignored and PC audio is muted. To turn
it off, tap the bar at the top of the iPad's screen to open the controls and
switch **Drawing mode** off, or do it on the PC. While it is on, the switch is in
the iPad's **Settings** too, connected or not. Apple
Pencil (USB-C) has no pressure sensor, so its strokes don't change width with
pressure. If the iPad says **Apple Pencil can't draw on this PC**, the PC has
an older EternalMonitor or a Windows 10 version before 1809. Update both.

### Squeeze and double-tap

**Squeeze** an Apple Pencil Pro and a quick menu opens around its tip: Undo,
Redo, Brush, Eraser, Smaller brush and Bigger brush. It works on the graphics
tablet and over the PC's picture.

- Squeeze, move toward an action and let go. The direction is enough.
- Or squeeze once, then tap an action. A tap beside the menu closes it.

In the iPad's **Settings** > **Apple Pencil** you choose what **Squeeze** and
**Double-tap** do: open the menu, run one action, or nothing. Double-tap starts as
**Nothing** and also works with Apple Pencil (2nd generation). Tap **Quick menu**
there, with the iPad connected, to change what is in it. Each place can press a
drawing key, a shortcut of your own or a button, or right-click where the tip was.

Update both the iPad app and the computer app to use squeeze and hold.
With **Move without clicking** on, the Pencil only moves the pointer.

- **Hold middle button** sends a middle drag for panning in apps such as Krita. Squeeze
  and move the tip, over the glass or on it. A tip that touches meanwhile doesn't
  draw until you lift it.
- **Hold Space**, **Hold Ctrl** and **Hold Shift** hold that key while the Pencil
  goes on drawing. On a Mac, Ctrl is Command. They don't work in **Graphics tablet**.

By default, squeezing during a stroke does nothing. For a hold, you can turn on
**Squeeze during a stroke**. The middle button then ends the stroke and starts
panning. A held key lets you keep drawing. For the quick menu or a single
action, lift the tip before squeezing.

The first six press **Ctrl+Z**, **Ctrl+Shift+Z**, **B**, **E**, **[** and **]**. If
your drawing program has other keys, choose **Shortcut of your own** and type its
key. If nothing happens, look at **Settings** > **Apple Pencil** of the iPad itself:
what is turned off or runs a shortcut there doesn't reach EternalMonitor.

## Use the iPad as a graphics tablet (optional)

Use this mode to draw on the iPad while watching a monitor connected to your
PC. The iPad sends input over Wi-Fi or USB. The PC sends no picture or sound.
Both apps need a build with **Graphics tablet** support. If you connect an
iPad whose app doesn't have it, the PC goes back to Second screen or Mirror.

1. In the PC window, click **iPad settings** and turn on **Touch controls this
   PC**. **Drawing mode** also allows input.
2. On the iPad, tap the bar at the top and choose **Graphics tablet**. Or
   click it in the PC window, with the iPad connected. Connect the iPad again
   if it doesn't reconnect. With more than one monitor, click the one you want
   to draw on in the picture at the top of the PC window. This doesn't change
   which monitor **Mirror** shows.
3. Tap the bar at the top again. **Draw with** switches between **Apple
   Pencil**, which lets you rest your hand on the iPad, and **Finger**.
   Turn on **Move without clicking** to aim with the pointer and click with your
   keyboard or mouse, as in osu!. It works with an Apple Pencil that can't hover.
4. Tap **Drawing area** and set **Size**, **Horizontal position** and
   **Vertical position**. Each corner of the marked area maps to the same corner
   of the selected monitor. Keep **Match display proportions** on so circles stay round.
5. To work in a smaller part of a monitor, turn on **Fine adjustments**.
   Choose **On this iPad** to fit the pad under your hand, or **On the monitor**
   to choose where the pointer can go. Reduce the size first, then drag the
   highlighted area in the preview. Use the plus and minus buttons or keyboard
   arrows to adjust in steps of 0.1 percentage points. Tap **Done**.
   The iPad keeps the pad size and position. The monitor returns to its full
   area when you turn off fine adjustments, leave Graphics tablet or switch
   monitors.

The pad shows a grid, so your hand finds its place while you watch the monitor.
**Grid** switches between **Wide**, **Fine** and **Off**. What you draw shows on
the iPad too and fades after a few seconds. Turn it off with **Show strokes**. The
drawing itself is on the PC: undoing or erasing there changes nothing on the iPad.
No strokes show with **Dim screen** or **Move without clicking**.

**Dim screen** turns the pad black. The drawing area stays in the same place,
and so does the bar at the top. **Reset area** centers the full pad and
restores the whole monitor.

If the selected monitor disconnects, input pauses. Reconnect the monitor or
click another one in the picture at the top of the PC window. To see the PC on the iPad again, choose **Mirror** or
**Second screen** on the PC.

## Change the iPad's settings on the PC

Click **iPad settings** in the PC window. There you decide whether touch controls
the PC, whether the iPad's screen stays on, how the picture looks and how you
draw. You can also give the iPad a name. Clear the name to get back the one it had
at first. With an iPhone the button is **iPhone settings**. On a Mac the page has no
drawing and no ⌘ key.

- Changes apply at once. If the iPad says that one didn't work, it goes back and the
  window says so. If the iPad was gone before it could answer, the window shows what
  it says when it is back.
- The iPad keeps these settings, so they are the same on every PC you use it with.
- When you turn touch or Drawing mode on, the iPad says so and offers **Turn off**.
  The controls over the picture have the same switches.
- Only a paired PC, or one on the cable, can change anything, and only while the
  app is open on the iPad.
- While the iPad isn't connected, the page shows how its settings were last time.
  **Picture** belongs to the PC and can be changed then, too.

The iPad's own **Settings** keep how it connects, the language, help and
diagnostics. If one of the two apps is older and doesn't have this yet, everything
stays in the iPad's **Settings**: touch and the screen at the top, drawing under
**Apple Pencil**, and frame rate, live numbers and the ⌘ key under **Advanced**.

## Using EternalMonitor

- **Tap** to click. **Drag** to move something. **Two fingers** scroll.
  **Touch and hold** to right-click. Apple Pencil works as a pen in Windows.
  On a Windows PC, **iPad settings** > **Fingers work as** > **Touchscreen** gives
  Windows all your fingers instead, so you can pinch, too.
- **Open the controls** by tapping the small bar at the top of the picture or
  pulling it down. Tap beside the controls to close them. A **three-finger
  tap** opens them in **Mouse** mode. In **Touchscreen** mode that tap goes
  to Windows. See [what fingers work as](docs/keyboard-input.md#what-fingers-work-as).
- **Move or hide the bar** if it covers something. Slide it sideways, or open
  **Settings** on the iPad and turn on **Hide the bar over the picture**.
  The first time, tap **OK** on the hint. Hold one finger where the bar was
  to open the controls again. If you use a keyboard to control the PC,
  press **Control + Option + Command + ↓**. With VoiceOver or Switch
  Control, the bar stays visible.
- **A short tour** comes once with the first picture after a new install. To see
  it again, choose **Show the short tour** under **Help** on the PC, or in
  **Settings** on the iPad.
- **Change the screen from the iPad:** the controls switch between **Second
  screen**, **Mirror** and **Graphics tablet**. In Second screen they also have
  **Text size**, **Upright** and **Position**. In Mirror, **Fit** shows the whole
  picture or fills the iPad and trims the edges. Below them are **Settings** and
  **Disconnect**. With an older app on the PC, change the screen there.
- **Picture:** in the PC window under **iPad settings**, **Automatic** picks the best for
  your Wi-Fi or cable. **Sharper** makes text crisper, best on a cable or strong
  Wi-Fi. **Smoother** makes video and games move more steadily, on an iPad whose
  screen can show it. With **Mirror**, your PC's monitor has to show more than
  60 pictures a second, too. If your connection is too slow for either, your
  iPad gets **Automatic** for a while. You can change this while you're
  connected.
- **Sound:** PC audio plays on the iPad when the PC window says **Sound on
  iPad** and **Sound** in the controls on the iPad says **On this iPad**. To hear
  it from the PC as well, turn on **Play on the PC too** in the PC window, or **Play
  on your PC too** on the iPad.
- **Microphone** sends sound in the other direction. It's experimental and
  requires a [Windows source build with PortAudio](README.md#try-the-microphone-on-windows-experimental)
  and the Steam Streaming Microphone driver. Steam can stay closed. In a
  paired screen session, open the controls on the iPad. Tap **Microphone**,
  then **Share this time** and allow microphone access if asked. Select
  **Steam Streaming Microphone** in your call. Other apps using that input
  can hear you too. The camera can stay off. **Mute on PC** silences the
  input on Windows while the iPad keeps sending sound. Tap
  **Microphone on · Stop** on the iPad to end sharing.
- **Only watch, don't control:** turn off **Touch controls your PC** in the
  controls on the iPad, or **Touch controls this PC** under **iPad settings** on
  the PC.
- **Keyboard:** a keyboard attached to the iPad types on the PC. The ⌘ key
  works as Ctrl. Change it to the Windows key with **⌘ key acts as**, on the PC
  under **iPad settings**, **Advanced**.
- **Live numbers:** in the same place, turn on **Show live numbers** to see frame rate and connection quality while the
  controls are open.
- **Frame rate:** there too. **Automatic** follows the PC, up to
  what the iPad's screen can do. A number asks for that at most.

The app's settings open from the gear button in the top corner before you
connect, or from **Settings** in the controls while streaming.

## Keep both apps up to date

The Windows and iPad apps can have different version numbers. Update the
device named in the message.

**On the PC**, a line at the bottom of the window says what gets better.
Click **Update now**. It takes about half a minute, and Windows asks for
permission once. A small window says how far it is while EternalMonitor is
closed, and then the app opens again. If your iPad is connected, its picture
comes back by itself. **When I'm done** waits until you disconnect.

If **Update now** opens the download page, run the Windows installer yourself.
**Later** asks again in a week, then in a month. After that a small **Update**
stays at the top of the window. If you quit while an update is ready,
**Update and close** installs it and leaves EternalMonitor closed.

After an update, **What's new** shows what changed, on the PC and on the iPad.
It's in **Settings** too, and on the PC under **Help**.

In the PC window's **Settings**, **Check for updates automatically** turns the
daily check on or off. **Check now**, under **Advanced**, checks right away.
If that check fails, the same row explains what happened. You can still
install a version the PC found earlier if it remains on offer.

**On the iPad:** open [EternalMonitor in the App Store](https://apps.apple.com/app/id6774838098)
and tap **Update** if an update is available.

**For beta testers:** the connect screen says **A new version is ready in
TestFlight**. Tap **Open TestFlight**, then **Update**. The app's settings show
the same message under **About EternalMonitor**. A small window also says **A new version of
EternalMonitor is ready**. After **Later** it comes back at most every three
days. To get new versions without asking, open
TestFlight, tap **EternalMonitor** and turn on **Automatic Updates**.

The update check reads a small file from eternalmonitor.dev. It sends nothing
about you or your devices.

## Uninstall

In Windows, open **Settings > Apps**, find **EternalMonitor** in the list and
choose **Uninstall**. If the app is open, it closes first.

You're asked whether your settings and paired devices should go too. **No**
keeps them for the next time you install EternalMonitor. **Open when
Windows starts**, the graphics card you picked and the connection to your AI
agents go either way.

If you turned a microphone off in EternalMonitor, turn it on again before you
uninstall, or later in the Windows sound settings.

## If something goes wrong

On the PC, click **Help**, then **Fix a problem**, and pick what's going
wrong. EternalMonitor looks for the cause, fixes what it can and tells you
what it changed. **Undo** takes that back. If it can't fix it, you can read
the report and send it to us.

To look yourself, click **Help**, then **Check connection**. Check the network,
Windows Firewall, USB, Second screen and app compatibility in one place.
USB is optional when you're using Wi-Fi. A check that couldn't finish
doesn't prove anything is broken. Use **Check again** after making a change.

**Fix it** beside a finding repairs it and tells you what it changed.
**Get help** includes a short summary that you can review before sending.
If **Check for a fix** appears, it looks for a Beta related to the issue.
Opening the Beta page doesn't install anything or change your update channel.

On iPad, you can paste an address with a port into the address field.
If the port conflicts with a port you entered, choose which one to use.
To stop retries while the iPad is offline or waiting for a paired PC, turn
off **Connect by itself** in the iPad app's **Settings**. You can
still tap **Try again**.

Find the message you see in the first column. Each one is quoted exactly as
the app shows it, so you can search this page for its first few words. The
apps use curly apostrophes (’) in a few messages; if a search finds nothing,
try fewer words. The iPad says "Mac" where it is about a Mac, and "computer"
while it doesn't know which one you have. If your problem isn't here, see [Known issues](https://eternalmonitor.dev/known-issues.html).

### Messages on the iPad

| What the iPad says | What it means | What to do |
| --- | --- | --- |
| **Open EternalMonitor on your computer** | The iPad looked on its network and no PC with EternalMonitor open answered. It keeps looking. | Check that EternalMonitor is open on the PC and both are on the same Wi-Fi, not a guest network. If your PC still doesn't show up, tap **Scan the code**, **Use a cable** or **Type an address**. |
| **One switch is off** | The iPad isn't allowed to use your local network, so it can't find or reach the PC over Wi-Fi. | Tap **Open Settings** and turn on **Local Network**, or go to **Settings > Privacy & Security > Local Network** and turn on **EternalMonitor**. Then come back to the app. A USB cable works without this setting. |
| **We can't get its address. Scan the code it shows instead.** under a found PC | The iPad saw the PC's name but not its address. | Scan the QR code in the PC window. If it shows none, click **Connect another iPad** there, or type the **Address** from its **Settings**, under **Advanced**. |
| **Is EternalMonitor open on your computer?** | Nothing answered, and this iPad hasn't connected to a computer before. | Open EternalMonitor on the computer. If it isn't installed yet, tap **Share the download link** to send the link to your computer. Otherwise tap **Type the address** or **Use a cable**. |
| **Your PC isn't answering** | The iPad got no reply where the PC was. | Wake your PC and check that EternalMonitor is open. With **Connect by itself** on, the iPad connects by itself when a PC you paired is back. Otherwise tap **Try again**. |
| **We can't reach that PC** | Nothing answered at the address you typed. | Check the **Address** on the PC, in **Settings** under **Advanced**, and that EternalMonitor is open there. |
| **Your computer is listed but didn't answer** | The PC appeared at that address on the same network, but gave no reply. | On Windows, open EternalMonitor. If you see a firewall warning, click **Fix it**. Then open **Help** and choose **Check connection**. On a Mac, make sure EternalMonitor is open, or connect with a cable. Then try again. If you reinstalled the app on a paired computer, tap **Forget this PC** and pair again. |
| **That address is outside this network** | The PC's address belongs to another network than the one your iPad is on. | Join the PC's network, then come back to the app. If both are on the same Wi-Fi, check the address the PC window shows. |
| **This may be a VPN or virtual address** | The address looks like one that a VPN or a virtual machine gave the PC. An iPad on your Wi-Fi usually can't reach it. | Tap **Type the address** and type the PC's Wi-Fi or Ethernet address from the PC window. |
| **This iPad isn't on Wi-Fi** | Your iPad has no network. | Connect to Wi-Fi or use a USB cable. |
| **You're using mobile data** | Mobile data can't reach a PC at home. | Join the PC's Wi-Fi or use a USB cable. |
| **We can't reach that address** | Your iPad's network has no way to that address. | Join the Wi-Fi the PC is on, and check the address the PC window shows. |
| **Graphics tablet needs touch controls** | The PC is set to **Graphics tablet**, and touch controls are off on the iPad. | Tap **Turn on and connect**. |
| **Your PC answered, but no picture came** | The iPad didn't receive a complete picture. | Open EternalMonitor on the PC, then tap **Try again** on the iPad. If it happens again, open **Settings** on the PC, click **Advanced**, then **Restart** next to **Streaming**. In 0.3.x, **Restart** is on the **Stream** page. If that doesn't help, quit EternalMonitor and open it again: on Windows, click its icon next to the clock, then **Quit**; on a Mac, press ⌘Q. Closing the window may only hide it. After two attempts without a picture, the iPad pauses automatic retries until you retry. |
| **Your PC can't share its screen yet** or **The second screen didn't start** | On PCs with two graphics chips, often laptops, Windows only shares the screen from the chip it's connected to. | Look at EternalMonitor on the PC. It shows how to choose the other graphics card. |
| **That's the code, not the address** | A six-digit number was typed where the address goes. | Type the **Address** from the PC window, for example 192.168.1.20. The iPad asks for the code after it connects. |
| **That looks like your router** | Nothing answered at an address ending in .1, which is usually the Wi-Fi router. | Type the **Address** shown in the PC window. |
| **We can't find that address** | The iPad couldn't find anything by that name. | Type the **Address** exactly as the PC window shows it. |
| **The cable isn't working yet** | The cable connection failed. | Open EternalMonitor on the PC. Unlock your iPad and tap **Trust** if asked. Then unplug the cable and plug it in again. |
| **The cable came out** | The cable came out, or the PC lost it. | Plug the cable back in. The iPad reconnects by itself. |
| **The cable is turned off** | **Connect by cable** is off in the iPad app's settings. | Tap **Use a cable** to turn it on again. |
| **We couldn't connect** | The connection failed for another reason. | Check that both are on the same Wi-Fi and that EternalMonitor is open on the PC, then tap **Try again**. |
| **Something went wrong on this iPad** | Something on the iPad side didn't start. | Close EternalMonitor on the iPad and open it again. |
| **That isn't the code. Try again.** | The code typed isn't the one the PC shows now. | Type the six digits currently shown on the PC. The code changes when someone clicks **New code** on the PC. |
| **Too many tries. Try again in … s.** | The PC stops accepting codes from an iPad for a minute after five wrong ones. After ten wrong codes from any iPads in ten minutes, it pauses code pairing for ten minutes and changes the code. | Wait until the button counts down, then enter the code again. If the PC says **Too many wrong codes**, scan the QR code, use a USB cable, or click **Show a new code** on the PC and type that one. |
| **Lost your computer. Checking why** | The PC stopped responding during the stream. The iPad is finding out what happened. | Wait a moment. It then says what to do. |
| **It was stopped on your PC** | Someone clicked **Disconnect** or **Stop** on the PC, or closed EternalMonitor. | After **Disconnect** on Wi-Fi, tap **Try again** or your PC on the iPad. On a cable, click **Connect again** on the PC, or unplug the cable and plug it in again. After **Stop**, click **Start streaming** on the PC first. |
| **Your PC isn't sharing its screen** | EternalMonitor is open on the PC, but streaming is off. | Click **Start streaming** on the PC. The iPad connects by itself. |
| **Your PC had to stop sharing its screen** | The PC ran into a problem while streaming. The line below says which. | Start streaming again on the PC. The iPad connects by itself. |
| **The connection ended** | The connection dropped, for example in a Wi-Fi stall, or EternalMonitor restarted itself on the PC. | Tap **Try again**. With **Connect by itself** on, the iPad tries again by itself first. |
| **Your PC went to sleep** | Windows put the PC to sleep while it streamed. | Wake the PC. If the iPad shows a button to wake it, tap that and wait up to a minute. It can only do so where the PC allows waking over the network, and that often doesn't work over Wi-Fi. With **Connect by itself** on, the iPad connects by itself. Otherwise tap **Try again**. |
| **No answer after a minute** | The computer didn't answer the wake request in time. | Wake your computer, then tap **Try again**. |
| **Couldn't send the wake request** | The iPad couldn't ask the computer to wake up. | Wake your computer, then tap **Try again**. |
| **Your PC is shutting down** | Windows shut down, restarted or signed out while the PC streamed. | Turn the PC on, sign in and open EternalMonitor. The iPad connects by itself, or tap **Try again**. |
| **Your PC is busy with another screen** | Only one iPad can connect at a time. | Disconnect the other iPad first, then tap **Try again**. |
| **Your PC is updating EternalMonitor** | The PC is installing a new version. | Wait. With **Connect by itself** on, the iPad connects again by itself. Otherwise tap **Try again** once EternalMonitor has opened on the PC. |
| **Your PC isn't back from its update yet** | The update is taking longer than expected. | Check that EternalMonitor opened again on the PC. Windows may be waiting for you to click **Yes** there. Then tap **Try again**. |
| **This app needs an update** | The iPad app is older than EternalMonitor on your PC, and the two can't connect. | Tap **Open the App Store** or **Open TestFlight**, then **Update**. Connect again afterwards. |
| **Your PC needs an update** | EternalMonitor on your PC is older than the iPad app, and the two can't connect. | On the PC, the window says **Update this PC to connect your iPad**. Click **Update now**. If the button says **Check for updates** instead, click it, then click **Update now** when it appears. If no update is found, click **Download from the website** and run the installer. |
| **This app and EternalMonitor on your computer are different versions. Update both, then try again.** | The two apps can't connect. | Install matching versions on both, then connect again. |
| **A new version is ready in TestFlight** | A newer iPad app is available. TestFlight builds only. | Tap **Open TestFlight**, then **Update**. |
| **Apple Pencil can't draw on this PC. Update EternalMonitor on the PC; Windows 10 needs version 1809 or later.** | The PC has an older EternalMonitor, or Windows 10 older than version 1809. | Update EternalMonitor on the PC, and update Windows. |
| **That code isn't from EternalMonitor. Scan the one your computer shows.** or **That code couldn't be read. Scan it again, or type the address.** | The camera read a different code, or couldn't read it. | Scan the code in the PC window, or type the address instead. |

### Messages on the PC

| What the PC window says | What it means | What to do |
| --- | --- | --- |
| **Streaming is off** | EternalMonitor isn't accepting iPads right now. | Click **Start streaming**. |
| **This PC isn't on a network** | The PC isn't connected to Wi-Fi or Ethernet. | Connect the PC to your network, or use a USB cable. |
| **Sorry, the cable didn't connect** | The PC couldn't reach the iPad over the cable by itself. | Click **Install**, or **Use Apple Devices** if you have it. **Use Wi-Fi** goes on without the cable. |
| **Windows is still getting ready for your iPad** | Windows sets up a new iPad and gets what it needs from the internet. | Connect the PC to the internet and wait a few minutes. Wi-Fi works meanwhile. |
| **Video is using the processor instead of the graphics card** | The graphics card couldn't encode the video, so the picture may lag and the PC may run hot. | If the message has **Use recommended settings**, click it. Otherwise update the graphics driver from NVIDIA, AMD or Intel, then click **Restart** if the message has it, or quit EternalMonitor and open it again. Some graphics cards can't encode video at all. |
| **The monitor you chose isn't connected** | Mirror uses the main monitor while the one you chose is away. | Reconnect it, choose another monitor in the picture above, or click **Use the main monitor** to follow the Windows main display. |
| **The second screen didn't start** | The iPad couldn't become a second screen, so it shows your main screen instead. **What happened** says why. | **Windows' display driver stopped responding. Restart the PC to use the second screen.** Restart Windows; this message has no button. **The second screen isn't installed…** or **Part of the EternalMonitor install is missing or blocked…** Click **Download installer** and run EternalMonitor-Setup.exe. It closes EternalMonitor and puts back what is missing. Connect the iPad again, and click **Fix it** only if the message comes back. **Windows didn't add the second screen in time…** Click **Fix it**. If it keeps happening, run EternalMonitor-Setup.exe again. When the line ends with **EternalMonitor also tries again by itself later.**, EternalMonitor remembers the failure on this PC, even after it closes, so iPads that connect get your main screen right away. It tries the second screen again by itself when an iPad connects after a wait of an hour at first, growing to a week if it keeps failing. After a graphics driver, Windows or EternalMonitor update, it tries again the next time it opens. Click **Fix it** to try now. |
| **The picture keeps freezing** | The picture stopped several times within a minute. | Click **Fix it**. EternalMonitor tries what usually helps, one thing at a time, and tells you what it changed. |
| **Paused** | Your iPad is connected, but Windows stopped sharing the screen. The message at the top of the window says why. The iPad keeps the last picture. | Follow that message. The picture comes back by itself once Windows allows it. |
| **Your PC is showing the lock screen or a permission prompt** | Windows hides the screen from apps while it's locked or asking for permission. The iPad keeps the last picture. | Unlock the PC or answer the prompt. The picture comes back by itself. |
| **Windows is changing the display** | The resolution changed, or a full-screen game or app started. | Wait. The picture comes back by itself. |
| **Windows won't share this screen from the graphics card EternalMonitor uses** | On PCs with two graphics chips, often laptops, Windows only shares the screen from the chip it's connected to. | Open Windows **Settings**, **System**, **Display**, **Graphics** (**Graphics settings** on Windows 10), choose EternalMonitor and pick the graphics card your screen is connected to (on a laptop, usually **Power saving**). If EternalMonitor isn't in the list, add it with **Browse**, then click **Options**. Quit EternalMonitor and open it again. |
| **Another app is recording or sharing your screen** | Windows lets only a few apps capture the screen at once. | Close the screen recorder or meeting app. The picture comes back by itself. |
| **This Windows session is disconnected** | A Remote Desktop session disconnected, so there's no screen to share. | Sign in at the PC itself. |
| **Restart the stream to use your changes** | Some choices under **Advanced** only apply when the stream restarts. | Click **Restart now**. The iPad reconnects by itself. |
| **Update the iPad app to connect** | The iPad app is older than EternalMonitor on the PC. | On the iPad, update EternalMonitor in the App Store, or in TestFlight if you're in the Beta. |
| **Update this PC to connect your iPad** | EternalMonitor on the PC is older than the iPad app. | Click **Update now**. If the button says **Check for updates** instead, the PC doesn't know about the new version yet: click it, then click **Update now** when it appears. If it still finds nothing, click **Download from the website** and run the installer. |
| **Your iPad app is out of date** | The connected iPad has an app older than 0.3.2. It still works. | Update EternalMonitor on the iPad in the App Store or, for beta builds, in TestFlight. |
| **… is ready**, with EternalMonitor and the version, or **A new Beta is ready** | There is an update for the PC. **What's new** shows what it brings. | Click **Update now**, or **When I'm done** to finish your session first. |
| **Connect this PC to the internet to check for updates.** or **This PC couldn't reach the update site, so check your internet connection.** | The PC couldn't get online or reach the site. | Check that a website opens on this PC, then click **Check now**. |
| **This PC can't find the update site by name, so try another network.** | The PC couldn't find the site's address. | Try another network, then click **Check now**. |
| **The update connection was refused, so try another network.** or **The update connection was interrupted, so try again or switch networks.** | The connection was refused or cut short. | Try again on another network. |
| **Check this PC's date and time because the update site's certificate couldn't be verified.** | This PC couldn't confirm the site's identity. | In Windows, check **Settings → Time & language → Date & time**, then try again. |
| **A secure connection to the update site failed, so try another network.** | The PC couldn't set up a secure connection. | Try another network. |
| **The update site took too long to respond, so try again later.** or **The update site returned an error, so try again later.** | The check timed out or the site reported an error. | Click **Check now** again later. |
| **The update information couldn't be verified, so try again later.** | The reply didn't contain the expected update information or it didn't pass the checks. | If the network asks you to sign in, do that first. Try the check again later. |
| **It updates when you disconnect** | The update waits until your iPad disconnects. | Go on as long as you like. **Do it now** ends the session and updates at once, **Cancel** drops it. |
| **Not updated. Windows needs a Yes** | Windows asked for permission and didn't get it. Nothing was changed. | Click **Try again**, then **Yes** when Windows asks. |
| **The download didn't come through** or **The update couldn't start** | Nothing was changed. | Check the internet, then click **Try again**. If it fails again, click **Download from the website** and run the installer. |
| **Another program was using EternalMonitor's files** | Windows couldn't replace a file. | Restart the PC, then click **Update again**. If the message names your AI agent, close it before trying again. If the file is still in use, click **Download from the website** and run Setup. |
| **The update was stopped halfway** | You stopped Setup while it was installing the update. | Click **Update again** to finish installing. |
| **The update was interrupted** | Your previous version is still running. The app couldn't tell how the update ended. | Click **Update again**. If that doesn't help, click **Download from the website** and run Setup. |
| **Setup couldn't finish** | Setup stopped with an error. | Click **Update again**. If that doesn't help, click **Download from the website** and run Setup. |
| **Updated, but the second screen needs a repair** | The new version runs, but Setup couldn't repair the display driver. | Click **Fix it**. |
| **EternalMonitor could not start** or **EternalMonitor stopped unexpectedly** | The app hit an error. The message names it and the log file. | Open EternalMonitor again; after a failed start it tries another way to draw its window. Update the graphics driver. If it happens again, send the log file it names, from `%APPDATA%\EternalMonitor\logs`, through the feedback form. |
| **The sound stopped working.** | The PC's sound couldn't be captured. The picture keeps working. | Click **Try again** beside the message. |

### Messages from Windows, and problems without a message

| What you see | What it means | What to do |
| --- | --- | --- |
| **Windows protected your PC** when installing | Windows doesn't know the installer's signature yet. | Click **More info**, then **Run anyway**, for a file you downloaded from eternalmonitor.dev. |
| **Windows Security Alert** about EternalMonitor (Windows 10) | Windows Firewall is asking whether EternalMonitor may use the network. | Tick **Private networks** and click **Allow access**. |
| **Windows Security**: **Do you want to allow public and private networks to access this app?** (Windows 11) | Windows Firewall is asking whether EternalMonitor may use the network. The prompt has only **Allow** and **Cancel**. | Click **Allow**. If you clicked **Cancel** and the iPad can't find the PC, run EternalMonitor-Setup.exe again. |
| The iPad never connects over USB | Usually the iPad is locked or doesn't trust the PC yet, or the cable only charges. The first time, the PC also needs the internet. | Unlock the iPad, tap **Trust**, and try another cable. Then unplug and plug in again. |
| The picture stutters or freezes on Wi-Fi | The Wi-Fi is losing data or is too slow. | Move closer to the router or use a 5 GHz network. Connect the PC to the router with a network cable, or use USB. |
| The second screen is small and blurry | Windows started it at a low resolution. | See [Known issues](https://eternalmonitor.dev/known-issues.html#second-screen-small). |

**Using a VPN such as Tailscale, or a phone's hotspot?** If the picture breaks
up, open **Settings** in the PC window, click **Advanced** and set **Packet
size** to **Smaller**.

**Start over with pairing.** On the iPad, tap **Forget** at **Forget paired computers** in
the app's settings (with an older app on the PC, under **Advanced**). On the PC, **Forget all iPads** in **Settings** makes every
iPad pair again.

## Getting help

In the PC window, open **Settings**, click **Advanced**, then **Performance**, and
click **Copy logs**. Review the text before sharing it. The full log can include
device names, user folders and network addresses.

If **Second screen** won't start, try **Mirror** on the same cable or Wi-Fi
connection. Move a window on the PC and check that it moves on the iPad.
Switch back to **Second screen** and tell us what you see on the iPad. If
you see **What happened** on the PC, click it and include the exact message
in your report. Add the time and your time zone. Leave out pairing codes and
QR codes.

If Second screen failed on **Windows 10**, copy the logs before closing the app.
Look near the top for **Second screen on Windows 10 (latest attempt)**. If you
see `vdd_log=pending`, wait a few seconds and copy again. If you see
`vdd_log=found` and `vdd_log_adapter=pending`, the report is ready.
`win10_package` identifies the driver Windows used, which can differ from
the version on the installer. Share just the two lines starting with
`win10_start=` and `vdd_log=` in your
[bug report](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose).
If you need to send a full log, email [hello@sideband.studio](mailto:hello@sideband.studio).

Say what you tried, what you saw, your iPad model, and whether you used Wi-Fi or
USB. On iPad, open **Settings → Diagnostics** (with an older app on the PC,
**Settings → Advanced → Diagnostics**), then **Export diagnostics**
for a text file or **Copy diagnostics**. Include both reports when possible.
If the iPad has shared diagnostics, tap **Copy Support ID** on that screen
and email the ID to [hello@sideband.studio](mailto:hello@sideband.studio).
It helps us find the iPad report. We still need the message from Windows.

Reports include Windows build, CPU, GPU and driver details; iPad hardware,
iPadOS and app build; encoder/decoder setup, connection events and periodic
stream statistics. Each side records its own device information. Matching
session IDs and timestamps help compare the reports without changing the
wire protocol. Logs survive app restarts and rotate automatically. Windows
keeps three files up to 2 MiB each; iPad keeps three up to 1 MiB each.

Pairing codes and tokens are redacted from saved support logs and exports.
Reports still contain PC/device names and local network addresses. Review
them before posting publicly. Keep the QR code private while it's on the
screen, because anyone who scans it can connect. It changes after each use
and every ten minutes, so an old picture of it stops working.

Pairing keeps other people on your network from connecting. Between versions 0.4
and newer, picture, sound and input are encrypted too. If one side is older, they
are not: update both, and until then use EternalMonitor on networks you trust,
such as your home Wi-Fi.

### Automatic diagnostics

Configured releases send device information, errors and stream statistics to EternalMonitor support automatically. After a timeout, the iPad can report whether it found the PC and whether the address was on the same network. After a Windows update, the PC can report when the iPad first confirms it received video. To turn sharing off, use **Share technical details** in the Windows app's Settings, and on the iPad in Settings → Diagnostics (with an older app on the PC, Settings → Advanced → Diagnostics). Both also show the current upload state; on Windows, click **See what is shared**. Offline events retry after reconnection or relaunch. Graphics card and display names and network addresses may be included. From 0.3.4, Windows uploads remove the PC's name, the Windows user name, the user folder in file paths, the iPad's name and audio device names, keeping only each audio device's kind, such as headphones, and iPad uploads remove the PC's name; earlier versions include them. Pairing credentials, screen frames and audio are excluded. Manual exports remain available.

Uploads use encrypted HTTPS. Support history is retained for up to 30 days and may be removed sooner when storage limits are reached. Deleted or expired diagnostics can remain in daily backups for up to 7 more days. Disabling sharing clears pending uploads; diagnostics already sent expire under the retention policy. To have your diagnostics deleted, first turn sharing off on each device, because queued uploads retry. Then email hello@sideband.studio with each device's ID; the PC and the iPad each have their own. On Windows, click **Help**, then **Send feedback**, then **Copy with logs**, and paste the text into an empty document on your PC. Send us only the 32 characters after `installation_id=`; the rest has more about your PC than we need. On iPad, open Settings → Diagnostics (with an older app on the PC, Settings → Advanced → Diagnostics) and tap **Copy Support ID**. The [privacy notice](https://eternalmonitor.dev/privacy.html) covers what is sent and why. Existing releases require an update to enable uploads.
