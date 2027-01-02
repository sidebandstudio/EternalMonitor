## EternalMonitor unreleased

- Experimental Windows builds with PortAudio and Steam Streaming Microphone
  can receive audio from a paired iPad during a screen session. Choose
  **Microphone** on the iPad to share once or automatically with that PC.
  Check your input level and choose voice processing or original audio.
  You can mute on Windows or stop sharing from either device while the
  screen and camera stay connected. Thanks to
  [shijianover](https://github.com/shijianover) for the original implementation.

## EternalMonitor v0.4.1

Released [date set at release].

Update both apps to get the new controls. Your pairings, settings and
existing Deck pages carry over.

### Start on either device

- On the first launch, pick your language and preview Screen, Deck or
  Camera. On iPhone and iPad, **Get it on my computer** gives you the
  download link for Windows and Mac.
- Tapped **Find my computer** too soon? Go back to setup or get the app
  from the search screen. If you've used EternalMonitor before, you can
  go straight back to your usual connection.

### Put the screen and your drawing area where you need them

- In **Second screen**, turn on **Fine placement** on Windows or Mac.
  Choose a monitor, drag along its edge and preview where the pointer
  crosses. Arrow keys move one pixel on Windows or one point on Mac.
  Hold Shift to move ten at a time.
- In **Graphics tablet** on Windows, open **Drawing area** on your iPad
  or iPhone and turn on **Fine adjustments**. Position the drawing
  surface under your hand and choose the part of your monitor it controls.
- Squeeze Apple Pencil Pro for a quick menu around the tip. Customize
  the menu and gestures in Apple Pencil settings on your iPad.

### Keep Deck buttons within reach

- Turn on **Fixed grid** for one page and choose the rows and columns.
  Move buttons to exact slots, keep gaps and rotate your device without
  rearranging the page. Leave it off for automatic sizing.
- Add **Default mic** to mute just the default input. **Microphone**
  still controls all active inputs on Windows. Use **Switch apps** for
  Alt+Tab on Windows or Command+Tab on Mac.
- Turn on Replay Buffer in OBS and add **Replay buffer** and
  **Save replay** to the Deck. You can start and stop buffering, see
  whether it's on and save a clip without leaving your app.

### Connecting and picture quality

- After sleep or unlock, Windows can retry starting the second screen
  when the desktop is available again. It also checks which display
  belongs to EternalMonitor when other monitors reconnect.
- If your paired computer uses both Ethernet and Wi-Fi, your iPhone
  or iPad can try its other local address when reconnecting.
- iPhone and iPad give different advice when a computer doesn't answer
  and when video packets arrive without a complete picture.
- Still text sharpens sooner on Mac. On Windows, a hardware encoder
  that can't start at 120 fps can try again at 60 fps.

## EternalMonitor v0.4.0

Released December 26, 2026.

**EternalMonitor now works on Mac and iPhone.** Update both apps to get all
the new features. Your pairings, settings and buttons stay in place.

### Put your screen where you want it

- Use an iPad or iPhone as a second display for a Windows PC or a Mac with
  an Apple chip and macOS 14 or later. Drag the device in the picture of
  your desk to choose which edge your windows move across.
- On Windows, choose **Graphics tablet** to draw with Apple Pencil while
  looking at your PC monitor. Choose **Touchscreen** for finger gestures.
- Tap the handle at the top of the picture to change the mode, position,
  text size or sound.

### Buttons and camera

- Put shortcuts, volume, microphone controls and OBS buttons on the Deck.
  Hold a button to move it, or fill the device with buttons.
- On Windows 11, choose **EternalMonitor** as the camera in a video call.
  Your iPhone or iPad asks before it turns on either camera.
- To let a local AI agent arrange your screen or edit buttons, turn on
  **Settings > Use with your AI agent**.

### Connecting and updating

- With 0.4 on both devices, video, audio and input are encrypted. If you
  still use an older app, connect on a trusted network.
- Most Windows PCs can now connect by USB without Apple Devices. Unlock
  the iPad or iPhone after plugging it in. If you need help, choose
  **Fix it** on the PC.
- **Reconnect automatically** has its own switch again. If an older
  iPad app can't connect, choose **Let it connect** on the PC.
- If you previously chose **YUV420** to correct colors, select it again.

## EternalMonitor v0.3.9

Released December 24, 2026.

This is an update for the PC. It works with the free iPad app on the App
Store, so your iPad needs nothing new. One feature is different: **Graphics
tablet** needs the iPad app from TestFlight for now.

### Setup and the app are signed

- Windows now shows who made EternalMonitor: the publisher is **Ali Younes**,
  the developer behind Sideband Studio.
- **Windows protected your PC** can still appear for a while, until Windows
  knows the new signature. If you downloaded Setup from eternalmonitor.dev,
  click **More info**, then **Run anyway**.
- Setup closes a running EternalMonitor by itself. The app also starts on
  PCs that don't have Microsoft's C runtime.

### Better help when a connection stops

- Open **Stream** and choose **Check connection** to check the network,
  firewall, USB connection, Second screen and app compatibility. You can
  review a short summary before you send it with **Get help**.
- Choose **Update after streaming** to install an update once you stop, so it
  doesn't interrupt your session.

### Faster and lighter

- EternalMonitor uses less memory while it waits for an iPad.
- Mirroring a monitor that is turned in Windows is much faster, above all
  at 4K.
- A stream that was stopped or restarted can no longer show a wrong notice
  or skip the graphics card in the next one.
- After a network change, the PC tries an address again that Windows refused
  before.

### New for the TestFlight app: Graphics tablet

Draw or point on the iPad while you watch your PC's own monitor. The PC
sends no picture or sound.

- This needs the [iPad app from TestFlight](https://eternalmonitor.dev/download.html#ipad)
  for now. If you connect an iPad with the App Store app, the PC goes back
  to Mirror or Second screen by itself.
- On Windows, open **Stream** and choose **Graphics tablet** under **Use the
  iPad as**. **Map to** picks the monitor.
- On the iPad, turn on **Control PC** in Settings and connect. **Active area**
  sets which part of the iPad you draw on, and whether you use Apple Pencil
  or a finger.
- **Move without clicking** aims with the pointer and leaves clicking to your
  keyboard or mouse, as in osu!.

Thanks to Mankirat Singh for the lower memory use (#320).

## EternalMonitor v0.3.8

Released December 21, 2026.

### Windows fixes for Second screen

- Clicking **Stop** in the app or tray now removes the virtual monitor even
  when EternalMonitor stays open. The monitor also disappears if the
  stream fails and needs a manual restart.
- If a connection drops briefly, the iPad still has 10 seconds to reconnect
  without moving your windows.
- Second screen can start on PCs where Windows PowerShell is missing from
  the system search path.

Install this update on the PC. Your current iPad app keeps working.

## EternalMonitor v0.3.7

Released December 18, 2026.

Windows 0.3.7 works with the free iPad app on the App Store, including
version 0.3.6. If you already have it, you can keep using it.

### Control the stream from the Windows tray

- Close the window and your iPad stays connected. Click the EternalMonitor
  icon near the clock to reopen the window. If you don't see it, click
  the up arrow first.
- Right-click the icon to see which iPad is connected, switch between
  **Mirror my screen** and **Second screen**, or restart the stream.
  If Windows can't start the second screen, the menu tells you that
  your iPad is mirroring.
- **Stop** disconnects the iPad and leaves the app open. **Start** lets
  it connect again. **Quit** exits the app.
- Prefer to exit when you close the window? Turn off **Keep running in
  the system tray** in Settings.

### Connections and displays

- PCs with several network adapters now reply from the address the
  iPad contacted. This helps when Ethernet, Wi-Fi and a VPN are active
  at the same time.
- Picture quality recovers more reliably after a slow connection or a
  switch between Wi-Fi and USB. Old stream workers can no longer stop
  their replacements.
- Setup removes extra copies of EternalMonitor's virtual display device.
  The Windows app gives clearer advice when an NVIDIA driver needs an
  update or the card can't encode video.
- Windows keeps your paired iPads and other settings when it encounters
  an option saved by a newer version that it doesn't recognize.
- A discovery fix reduces unnecessary CPU use while waiting for an iPad.

### iPad

- The App Store build directs you to the App Store for updates.
  The beta continues to use TestFlight.

### Known issues

- Second screen works best on Windows 11. On Windows 10, the virtual
  display may fail to start. You can still mirror your PC.
- If Windows is set to **PC screen only**, press Win+P and choose
  **Extend** to use the iPad as a second screen.

Thanks to Mankirat Singh for the tray controls and discovery fix (#314)
and to Kivan12 for preserving pairing and settings (#315).

## EternalMonitor v0.3.6

Released November 25, 2026.
Windows and iPad versions listed on the download page work together.
Each 0.3.6 app works with the other app on 0.3.5, 0.3.4 and 0.3.3.

### Second screen

- Portrait for the second screen: Settings > Display > Orientation makes
  it a tall screen, for a chat or a long page with the iPad held upright.
  Mirroring a screen turned to Portrait in Windows now shows a picture
  instead of none.

### Diagnostics

- Automatic diagnostics go to EternalMonitor's new support address.
  Update both apps so we keep receiving reports when something goes wrong.
- Routine log lines stay on your device. The apps send warnings, errors,
  crash reports and a short summary of each session and connection
  attempt. The privacy policy lists what is sent.

### Known issues

- If Windows has set the virtual display to **PC screen only**, Second
  screen shows the PC's own screen. Press Win+P and choose **Extend** once.

## EternalMonitor v0.3.5

Released November 20, 2026.
Windows and iPad versions listed on the download page work together.
Each 0.3.5 app works with the other app on 0.3.4 and 0.3.3.

This release fixes the problems reported with 0.3.4.

### Problems you reported

- Second screen can now start when Windows already shows the virtual
  display beside your screen, instead of showing the PC's own screen.
- On laptops, Second screen's background tasks can now run on battery.
  Updating repairs them on existing installs.
- With **Match the iPad's resolution** on, the Windows app's Settings >
  Display has a Resolution choice for each iPad's second screen. Connect the
  iPad to choose. A smaller size can make text larger and motion smoother.
- When Windows starts EternalMonitor at sign-in, the window minimises
  shortly after it opens. It stays open when it needs your attention.
- If a Windows Firewall rule blocks EternalMonitor, the PC says so and can
  remove it in one click. Setup removes a block left by a dismissed
  firewall prompt. If Windows blocks all incoming connections, the PC says
  how to let iPads in.
- On Windows 10, when Second screen can't start, the PC says so and can
  mirror your screen instead.
- Screens with an odd width or height now stream.

### On the iPad

These need the 0.3.5 iPad app, and most also need the 0.3.5 PC app.

- When a paired PC that didn't answer shows up on your network again, the
  iPad connects by itself. It can also find a saved PC again when its
  address on your network changes.
- The iPad says when the PC is locked, restarting its stream, stopped for
  good, out of date, or unable to capture from its graphics card.
- The iPad says when Wi-Fi is off. If the PC couldn't reach Apple's USB
  service during a recent session, it suggests checking Apple Devices on
  the PC.
- When both apps support it, the iPad draws the pointer apart from the
  video, so it can move while the desktop is still.
- On lossy Wi-Fi, the iPad keeps repairing a keyframe for longer, and asks
  for a new one when a first picture never completes.
- If no video arrives over Wi-Fi, the iPad can ask the PC for smaller
  packets or try the PC's other address on your network.
- When the PC sleeps, shuts down or signs out, the iPad is told at once
  instead of waiting.
- When a PC doesn't answer over Wi-Fi, the iPad's diagnostics record
  whether it was seen at the address tried.

### Reliability

- If a hardware video encoder is slow to open, video starts on the
  processor and switches over if the encoder opens in time.
- Supported NVIDIA and Intel Quick Sync encoders change quality without
  restarting.
- PC audio comes back when another app lets go of the output.
- Capture recovers after sleep, a lost display and repeated access loss.
  Losing the window's graphics device no longer stops the window or the
  stream.
- If a graphics driver stalls the window at start, the app says so.
- A still mirror can show its first picture before the desktop changes.
- Second screen retries after unlock when locking the PC interrupted it,
  and reads settings saved in another code page. On a laptop with two
  graphics cards, if turning on the virtual display takes the laptop's own
  panel away, the app keeps the virtual display on and asks you to restart.
- The iPad's session stays up while the PC restarts its stream, for up to
  20 seconds after the last frame.
- Input from the iPad is handed to Windows off the PC's network loop, so it
  can't hold the connection up.
- On a laptop, the graphics card that encodes video can be woken when an
  iPad looks for PCs, which can shorten the wait for the first picture.

### Known issues

- If Windows has set the virtual display to **PC screen only**, Second
  screen shows the PC's own screen. Press Win+P and choose **Extend** once.

## EternalMonitor v0.3.4

Released November 3, 2026.
Windows and iPad versions listed on the download page work together.
Each 0.3.4 app works with the other app on 0.3.3.

This release fixes the problems reported with 0.3.3.

### Problems you reported

- EternalMonitor no longer closes at start on PCs with AMD graphics, or
  crashes on some with Intel graphics.
- On laptops with two graphics cards and no picture, the PC spots the wrong
  card and fixes it in one click. If the screen moves cards, the second
  screen is retried.
- Over USB on slower PCs, a big screen change lowers quality instead of
  freezing the picture.
- After a lost frame on Wi-Fi, the iPad keeps the last clear picture, not
  smeared blocks or error -12909, and says **Restoring the picture…**.
- If EternalMonitor can't start and a newer version is out, it offers the
  download page. When an update doesn't finish, the PC says why.
- If another program holds port 9876, the Stream page names it. Streaming
  starts once it's free.
- With the lid closed, the PC says **No display is on** and how to keep
  streaming, and resumes when a screen is back.
- If the PC's address belongs to a VPN or virtual adapter, it also shows its
  home network address.

### Settings

- Both apps come in 11 languages, picked in setup or Settings. Messages and
  diagnostics stay in English.
- A new **Troubleshooting** section has the graphics card, window drawing,
  video encoder and VPN packet size.
- Pairing and input handling are stricter. **Listen on** in Troubleshooting
  limits iPads to one network.

### Reliability

- On NVIDIA graphics, an iPad Pro's full-size second screen gets nearly
  every frame with **Encoder input** on Automatic, up from about 91%.
- If the second screen can't start, the PC mirrors and retries later, even
  after a restart, or at once after a driver, Windows or app update.
- A stuck graphics driver no longer freezes a session: video uses the
  processor until it answers.
- On a slow disk, falling back from the second screen no longer pauses the
  stream.
- If Wi-Fi briefly cuts the iPad off, the PC streams on for up to 10
  seconds. When the PC ends a session, the iPad reconnects at once.
- On Wi-Fi a still desktop flashes less, and short PC stalls end without an
  extra freeze.
- After a stall, Apple Pencil strokes no longer lose points.
- If iPadOS blocks Local Network access, the iPad offers **Open Settings**
  and says USB still works.
- Pulling the USB cable no longer leaves a key or mouse button held down.
- PC audio comes back after iPadOS resets its media services.
- The pairing code goes once you type the sixth digit.
- With the on-screen keyboard up, a hardware keyboard no longer drops keys.
- After a stream restart, the iPad no longer shows an old frame.
- A rare iPad crash when the picture closes is fixed.

### Diagnostics and privacy

- Diagnostics now remove your PC's, iPad's and audio devices' names, and
  your Windows user name and folder. **Copy logs** and the iPad's Copy and
  Export keep them.
- If you share diagnostics, the iPad reports crashes, hangs and unexpected
  exits: app and system details only.
- Settings says whether sharing is on and when diagnostics were last sent.

### Known issues

- If your PC's screen stays black after installing or after Second screen,
  press Win+P and choose **PC screen only**, or restart the PC.

### What to test

Over Wi-Fi far from the router, move windows on the PC: the picture should
never smear and recover after **Restoring the picture…**. A busy PC may
pause it briefly.

Turn off EternalMonitor in iPad Settings > Privacy & Security > Local
Network: the iPad should offer **Open Settings**, and USB should still
connect.

Keep **Automatically share diagnostics** on. If the app crashes or freezes,
send us the **Support ID** from Settings > Support > Diagnostics with the
time. Copy and Export should stay put while the status loads.

## EternalMonitor v0.3.3

Released October 27, 2026. Windows and iPad versions listed on the download page
work together. Each 0.3.3 app still works with the other on 0.3.1 or 0.3.2.

This release fixes **Second screen** on PCs where it didn't start, most often
laptops with Intel and NVIDIA graphics. The iPad then said **Your PC answered,
but no picture arrived**, and over USB the PC's screen blinked and Windows
played its connect and disconnect sounds every few seconds until the cable was
unplugged. Choosing **Mirror my screen** on the PC was the way around it.

### What changed

- The iPad shows the PC's main screen as soon as it connects, while the second
  screen starts. Once Windows adds it, the PC switches to it; if it shows no
  picture within 5 seconds, the iPad goes back to the mirror. Windows now gets
  up to 30 seconds to add it, not 10; if it never does, the mirror stays. Either way the PC says the second screen
  didn't start, and later connections mirror until you click **Try again**,
  restart the stream or change the mode.
- The PC turns the second screen on or off at most once every 10 seconds and
  keeps it on for 10 seconds after the iPad leaves, so a quick reconnect reuses
  it. The screen no longer blinks in a loop.
- The PC tries to start the second screen on the graphics card that drives the
  main screen. Before, the driver chose the card with the most memory, which on
  Intel + NVIDIA laptops drives no screen. This should help those laptops; if
  the second screen still doesn't start, **Mirror my screen** works. The driver
  still chooses when two cards share a name, when the PC can't write the
  driver's settings, or when another app installed the driver and chose a card.
- With **Match the iPad's resolution** on, as it is by default, the second
  screen starts at the iPad's resolution instead of a small, blurry 800×600.
  When the driver doesn't offer that size, it uses the largest one that fits.
- When the second screen doesn't appear, the PC's Stream page says why and what
  to do: run Setup again, restart the PC, or choose Extend with Windows key + P.
  Running Setup again repairs a display driver Setup installed whose device
  was removed or stopped working.
- The first picture arrives sooner on NVIDIA and Intel graphics, especially on
  a still second screen. **Mirror my screen** no longer waits
  for the second screen to turn off at startup.
- After two attempts in a row where the PC answered but sent no picture, the
  iPad stops reconnecting and says to choose **Mirror my screen** on the PC
  (**Main display (mirror)** in 0.3.1). **Try again** starts over. This also
  ends the blinking with PCs still on 0.3.1 or 0.3.2.
- The iPad shows a **Support ID** in Settings > Diagnostics, with **Copy
  Support ID**, and feedback emails include it. PC Settings says **Match the
  iPad's resolution** applies the next time the second screen starts.
- After a failed attempt, the support diagnostics and **Copy logs** hold a
  display snapshot: why the second screen didn't start, and the graphics cards
  and displays Windows reports. The snapshot leaves out the PC's name and the
  user's name; the rest of the log still contains them. Diagnostics name
  Windows 11 correctly.

### What to test

On a laptop with Intel and NVIDIA graphics, choose **Second screen** and connect
the iPad over Wi-Fi, then over USB. The PC's screen should appear at once, then
the second screen a few seconds later, at the iPad's resolution (or the largest
size that fits) while **Match the iPad's resolution** is on. If the second
screen doesn't come up, the iPad should keep the PC's screen with no blinking or
connect sounds, and the PC should say why. Send the PC's **Copy logs** text with
the time; it includes the PC's name.

With the iPad on 0.3.3 and a PC on 0.3.2 whose second screen fails, the iPad
should stop after two tries and say to choose **Mirror my screen**.

## EternalMonitor v0.3.2

Released October 22, 2026. Install the Windows and iPad 0.3.2 updates together;
an iPad on 0.3.1 still works with the Windows changes.

### What changed

- Apple Pencil lands under the tip when another monitor sits left of or above
  the main display, a cancelled stroke resumes instead of dropping, and Pencil
  works as a mouse if Windows cannot create its pen device.
- The iPad can fill its whole screen: choose **Picture: Fill** in Settings or
  tap the arrows next to the settings button. Fill trims the edges of the PC
  picture that don't fit; **Fit** still shows all of it, with bars.
- Plain-language messages in both apps say what happened and what to do, with
  **Try again**, **Search again** or **Open Settings**. The iPad looks for PCs
  as soon as it opens and spots a pairing code or router address typed as the
  PC's address. The PC's Stream page asks **Use the iPad as** (**Mirror my
  screen** or **Second screen**) and says why the picture paused while Windows
  withholds the screen.
- Windows updates itself: **Update now** checks the installer's SHA-256,
  installs it and reopens EternalMonitor, waiting for streaming to stop or for
  **Stop and update**. The iPad says when the PC is updating and when a new
  TestFlight build is ready. Both apps say which one to update when versions
  differ. A popup recommends each new version, and the PC says when the iPad
  app is outdated.
- The PC window opens on graphics drivers that crashed 0.3.1 at startup. If
  the host can't start or stops unexpectedly, it names the error and log file,
  and a helper process reports the crash and tries to turn the second screen
  off. Opening EternalMonitor again brings the running window to the front.
- EternalMonitor no longer opens a black console window next to the app.
- A USB connection stays up when the stream restarts. Capture blocked by the
  lock screen or a display change retries by itself. A hung or missing display
  task no longer stalls the stream. At quit, EternalMonitor tries to turn the
  second screen off even while Windows' display task is slow, and if it can't,
  a helper process tries again.
- PC audio starts cleanly and survives a large packet. With no iPad connected
  the PC stops encoding its screen.
- The installer allows display traffic on work or school networks and names
  the Windows version needed on older Windows. With VoiceOver on, the iPad's
  stream controls stay until you hide them.
- Logs collapse repeated lines and keep their last lines at quit. A Known
  issues page and the setup guide's tables list every message and what to do.
- **Send feedback** in both apps writes an email to the studio with the app
  versions and setup filled in; nothing is sent until you press Send. The iPad
  attaches its Diagnostics report, which you can remove, and problem cards
  offer **Report this problem**. Without an email app, **Copy message** works
  instead. After a few long sessions each app asks once how it's going, and
  the PC sidebar has a card for starring EternalMonitor on GitHub.

### What to test

On a PC where 0.3.1 closed right after opening, install this build: the window
should appear, or a message should name the error and log file. Send that file
with the time.

On a PC with 0.3.1, download the 0.3.2 installer and run it over 0.3.1;
0.3.1's banner only offers **View release**. From 0.3.2 on, **Update now**
installs a later build in place: once one is out, click it, approve the
prompt, and check that the new version opens, once while streaming with
**Stop and update**. On the iPad, tap **Open TestFlight** from the banner.

With a second monitor left of the main display, touch each corner of the iPad
picture with Apple Pencil; the pointer should be under the tip. Repeat with the
extended iPad display and with 125% scaling.

Tap **Send feedback** in Settings on the iPad and click it in the PC's sidebar:
check the email it writes, and tell us what you think.

## EternalMonitor v0.3.1

Install the Windows and iPad 0.3.1 updates together. This release includes Intel
hardware-encoding fixes and automatic support diagnostics. The affected Windows
10 / Intel Iris Xe device and physical iPad Pro M5 still need customer testing.

### What changed

- Intel Quick Sync uses its supported NV12 input format for H.264 and HEVC.
  Windows tries the remaining hardware encoders before falling back to CPU
  encoding and records each startup failure.
- AMD keyframe requests survive delayed encoder output, improving recovery when
  the iPad requests a fresh frame.
- The Windows host sends queued audio between video packets, reducing audio
  loss during large video bursts.
- Windows and iPad retain bounded logs across launches, including device and
  build details, encoder or decoder errors, connection history and stream
  statistics. Windows Copy logs includes native FFmpeg errors. On iPad, open
  Settings > Support > Diagnostics to copy or export a report.
- Both apps automatically send support diagnostics while running and retry
  queued events after reconnecting. Reports include device details, PC names
  and network addresses. Screen content, audio and pairing credentials are
  excluded. Automatic sharing can be disabled in Settings.

### What to test

Update both apps, keep the PC and iPad online, then connect over USB with Apple
Devices open on Windows. Stream for two minutes and check whether the hardware
encoder warning returns. Test H.264 first, then HEVC if you use it. If a problem
continues, send the time and time zone, a screenshot of the warning and the
Diagnostics upload status so support can find the reports.

## EternalMonitor v0.3.0

v0.3.0 is the current stable release. Install the Windows app with iPad
v0.3.0, TestFlight build 143. The Windows installer is unchanged from
v0.3.0-rc.1. It passed the automated tests on the reference PC and a physical
iPad; the hands-on checks below remain. New users can follow SETUP.md.

### What changed

- Lost video fragments can be requested again within a bounded repair window.
  The window follows real WiFi timing: it waits for late and reordered packets
  instead of discarding their frames. The quality popover reports repaired
  fragments, dropped frames and jitter.
- A USB connection uses Apple's device service on Windows and the same negotiated
  session as WiFi. The app can take over when a cable connects and reconnect to
  WiFi when it disconnects. USB needs Apple's Apple Devices app from the
  Microsoft Store, open while you stream. When an iPad is plugged in and Apple
  Devices is closed or missing, the host says so and offers to open it or links
  to the Store. Accept Trust This Computer on the iPad.
- PC audio uses 48 kHz stereo Opus. The iPad's audio setting mutes playback without
  disconnecting video. Quiet packets are compact; Opus packet-loss concealment
  covers missing audio. This version does not provide Opus in-band FEC.
- Pair with the six-digit host code or its QR code. Remembered hosts use a token
  stored in the iPad Keychain. Regenerating the host token requires pairing again.
- Hardware and on-screen keyboards, sticky modifiers, indirect pointer buttons
  and hover extend the existing touch and Pencil controls.
- Apple Pencil draws as a Windows Ink pen with pressure and tilt. Drawing mode
  ignores fingers on the canvas, mutes PC audio and asks for the highest USB
  frame rate. In Clip Studio Paint, choose the Tablet PC setting.
- The host offers 30/60/90/120 fps; the iPad requests 30/60/120 fps. The lower limit
  wins. HEVC remains optional. YUV420 remains the default encoder input because
  the AMD encoder does not accept BGRA; BGRA input is opt-in.
- The host shows client, USB and audio status, rotates its session log, and can
  check for updates. The Windows installer configures its firewall rules and VDD
  task permissions. Continue checking these Windows behaviors on your hardware.

### Please exercise on a physical iPad

Pair on the local network, test H.264 and HEVC, then type and scroll through the
keyboard and trackpad. Connect, unplug and reconnect USB. Play audio and check
sync, mute and a Windows output-device change. Walk toward the WiFi edge and
watch repairs rise without long freezes. On a ProMotion iPad, try 120 fps with
the virtual display at 120 Hz. Draw in Clip Studio Paint with Drawing mode over
USB, including pressure, tilt and a resting palm. Report the GPU, codec, host
log and visible error.

On the reference PC a physical iPad streamed the 2732×2048 extended desktop over
USB-C for 30 minutes at 58 FPS with no dropped frames, and 3440×1440 over WiFi
for 30 minutes with 19 of 105,600 frames dropped. First-install trust, timed
takeover and WiFi fallback still need the hands-on pass. Pairing controls access but does
not encrypt video, audio or input, so use a trusted local network.

Known issue: on the reference PC (NVIDIA driver 591.86), Windows once stopped
with an NVIDIA kernel error about two seconds after a USB connection switched a
running mirror session to the extended display. A bounded retest of the same
build and driver repeated that switch five times, and later runs repeated it
again, without a crash. The driver fault is not understood. If it happens,
report the GPU driver version and the time.

## EternalMonitor v0.2.0

A ground-up revamp of the streaming core. Clean break: the v0.2.0 host and
iPad app only work with each other. Each side shows a clear "update the
other half" message if it meets a v0.1.x peer.

### Control the PC from the iPad
- Tap to click, drag to move the mouse, two-finger scroll, half-second hold
  for a right-click, Apple Pencil with pressure. On by default ("Control PC
  with touch" in the iPad Settings) and negotiated per session; the host
  never injects for a session that didn't ask.
- While control is on, a three-finger tap toggles the stats HUD.

### Protocol v2
- A real session: handshake with capability negotiation, busy rejection for a
  second device, instant reconnect takeover, liveness tracking, and clean
  goodbyes (including when the app is backgrounded).
- Host heartbeats, client receiver reports, keyframe requests, and NTP-style
  clock sync. The HUD's latency number is now a real end-to-end measurement.
- Media is raw Annex B in a fixed 32-byte header; FlatBuffers is gone.

### Reliability
- Adaptive bitrate: the host slider is now the ceiling, and the stream steps
  down under loss and back up when the network recovers.
- Keyframe recovery after loss (client-requested, host rate-limited), packet
  pacing on keyframe bursts, and automatic reconnect with backoff after
  "SIGNAL LOST".
- Host supervisor v2: an encoder crash auto-restarts the pipeline in about a
  second and the iPad resumes on the same session, with no reconnect and no
  re-handshake. Wedge watchdogs catch silent stalls.

### Video
- HEVC/H.265 as an experimental opt-in ("Prefer HEVC" on the host):
  negotiated per client, live mid-session codec switching, automatic H.264
  fallback.
- Real capture-time PTS (rate control finally sees true frame cadence), NV12
  decode output with proper BT.601/709 handling, aspect-fit rendering, and
  draw-on-demand (no more free-running 120 Hz redraw).
- The extended (virtual) display now offers the iPad's native resolution
  and refresh rate, and tears down when the client disconnects.

### Quality of life
- Settings apply from the first frame (including headless runs), atomic
  settings writes, mDNS advertisement without the periodic re-registration
  gap plus goodbye packets on exit, live host info (name, resolution, codec,
  bitrate) in the iPad Settings, "Keep screen awake" and "Resume after
  switching apps" toggles, VoiceOver labels, and the Syne display font
  actually rendering.
- The whole stack is now covered by tests: golden wire vectors parsed
  byte-for-byte by both languages, pure-logic suites with injected clocks,
  and end-to-end tests (including a full host→simulator stream in both
  codecs) running in CI on Linux, Windows, and macOS.

---

## EternalMonitor v0.1.2-mirror

Reliability release focused on the AMD encode path and a seamless, on-demand extended display.

### Extended display & virtual-display lifecycle
- **On-demand only:** the bundled virtual display driver now turns on **only once an iPad
  actually connects** and is torn down on exit — so an idle PC never shows a phantom second
  monitor even when "Extended display" is the saved capture target.
- **Crash-safe:** the virtual display is disabled unconditionally at startup and via a panic
  hook, so a crash or force-kill can't strand a phantom monitor.
- **Robust device control:** the installer's enable/disable scheduled tasks now resolve the
  virtual-display device at trigger time (name-agnostic) instead of baking a guessed device id,
  and the installer verifies the tasks registered.
- **Correct output:** on a PC that already has a second monitor, selecting the extended display
  no longer grabs the wrong screen; and the driver is disabled if it fails to attach.
- **Idle keepalive:** a blank/static extended display still delivers a first keyframe, so the
  iPad connects instead of timing out on black.

### AMD / encoding
- AMF now prepends SPS/PPS on forced non-IDR intra frames (not just IDRs), and retries the
  startup keyframe if parameter sets aren't available yet — fewer black-screen/desync cases.
- Configurable virtual-display attach timeout (`ETERNAL_VDD_TIMEOUT_SECS`).

### Diagnostics & networking
- Session log and the AMF packet capture now write to `%APPDATA%\EternalMonitor\{logs,
  diagnostics}` so they work under Program Files (they previously failed silently there).
- Per-frame log spam removed from the hot path.
- Fragment header now carries a per-run stream epoch for instant restart resync; the iPad's
  connect timeout extends once data starts flowing on a slow/jittery network.
- The displayed address / QR fall back to local-adapter enumeration when there's no default
  route, and the GUI shows a banner if the extended display falls back to mirroring.

### Carried forward from the in-development line
- Selectable capture display picker (Settings tab), active-capture-source readouts, the one-step
  Windows installer (`EternalMonitor-Setup.exe`), and GUI/iPad credits.

---

## EternalMonitor v0.1.1-mirror

### What's new
- Multi-vendor GPU support: automatic detection of NVIDIA, AMD, and Intel GPUs via DXGI
- Encoder fallback chain: NVENC → AMF → QSV → libx264 (software)
- Per-encoder optimized low-latency settings
- AMD H.264 hotfix: AMF output is now normalized for VideoToolbox decode, with AMF-only flag guards and stronger bitstream diagnostics
- Startup banner showing detected GPU, encoder, and listen address
- Suppressed mDNS multicast log spam from Tailscale interfaces

---

## EternalMonitor v0.1.0-mirror

First public release. Use your iPad as a wireless second monitor for Windows over local WiFi.

### What works
- Desktop mirroring at up to 60fps
- H.264 hardware encoding via NVENC (NVIDIA GPU required)
- WiFi transport over UDP
- Native Metal rendering on iPad at 120Hz ProMotion
- Auto-discovery via mDNS (or manual IP entry)

### Known limitations
- Mirror only — extended display requires the virtual driver (coming in v0.2.0)
- WiFi only — USB transport coming in v0.2.0
- No touch/input relay yet — coming in v0.3.0
- NVIDIA GPU required for this release — AMD support planned

### Requirements
- Windows 10 or 11 (64-bit)
- NVIDIA RTX GPU
- iPad running iPadOS 16 or later
- Both devices on the same WiFi network

### Installation
Download `EternalMonitor-v0.1.0-mirror-windows.zip`, extract, run `EternalMonitor-host.exe`, open the iPad app, enter the IP shown, tap Connect.
