# Drawing with Apple Pencil

Apple Pencil input uses the native Windows Ink pen API on Windows 10 version
1809 or later and Windows 11. Pressure, tilt, contact and hover travel as pen
events. The host does not send a second mouse click for the same Pencil event.
Windows may promote pen input to mouse messages for applications that request it.

## Graphics tablet sessions

[Graphics tablet](../SETUP.md#use-the-ipad-as-a-graphics-tablet-optional)
uses absolute coordinates on one Windows monitor. The iPad normalizes samples
inside the active rectangle, including coalesced Pencil samples. A contact
must start inside the rectangle. A drag that crosses an edge stays at that
edge until it returns or lifts. Pencil mode ignores fingers on the drawing
surface. Finger mode sends absolute mouse events. On a PC without Windows
pen injection, Pencil also controls the mouse without pressure or tilt.

The host samples monitor bounds without opening desktop duplication. If
the selected monitor disappears, its mapping goes stale or its bounds
change, the host releases held input. A missing named monitor never falls
back to another screen. The iPad learns the monitor size from the handshake
and subsequent heartbeats. Zero dimensions pause the pad.

The iPad advertises `FEATURE_TABLET` (bit 8) in HELLO2. A PC set to Graphics
tablet accepts only an authenticated client offering both this feature and
`FEATURE_WANTS_INPUT`. For an authenticated client without tablet support, the
PC goes back to the second screen or mirror it shared before, and the client
connects to that. A tablet-aware client without input permission gets
`TabletNeedsInput` (status 9). Only an accepted HELLO_ACK with
`HOSTCAP_TABLET` (bit 9) enters this mode. A PC that ignores the feature
continues to send video as usual. Switching between video and input-only
sessions requires a new handshake.

Pairing, liveness checks, receiver reports and input use the existing Wi-Fi
or USB transport. The host skips capture, audio and encoding. It sends no
independent pointer stream. The iPad enters the tablet surface without
waiting for a first frame and keeps its media receiver closed.

## Squeeze, double-tap and the quick menu

On an iPad for Apple Pencil Pro a squeeze opens a ring of four to eight actions
around the tip, on the graphics tablet and over the picture. iPadOS 17.5 or
later tells apps about it. A double-tap, on Apple Pencil Pro and the 2nd
generation, does nothing until someone chooses it under **Settings > Apple Pencil**.
Either can open the menu, run one action or do nothing.

- `QuickMenu.swift` has the rules, without UIKit. Squeezed, moved and let go,
  the action in that direction runs. Let go where the squeeze began, the menu stays
  for a tap. The middle is the way out. Near an edge the menu moves in: for the
  first 0.4 seconds a movement counts from where the squeeze began, so a flick works
  there too, and after that from what is under the tip.
- `PencilGestures.swift` lies over the drawing surface and hears both gestures.
  It is there for touches only while the menu is open. Then every touch is the
  menu's to its end, so what chooses or closes never draws, and the PC hears
  that the Pencil left. A stroke that begins during a squeeze closes the menu and
  draws nothing. Closed, the menu costs the hover path one comparison.
- The menu closes without a choice when the connection, the monitor or the
  picture's size changes, or the app leaves the front.
- iPadOS' own setting wins. If it says a squeeze or double-tap does nothing, it
  does nothing here, and if it runs a shortcut, no app hears of it.

### Holding something for as long as a squeeze lasts

A squeeze can hold the middle mouse button, Space, Ctrl (Command on a Mac) or Shift
instead. The computer advertises `MORE_PENCIL_HOLD` before the iPad sends these
ordinary mouse and keyboard events. An older computer keeps taking pen strokes.
Quick menu actions work independently of this flag.

- The button makes the Pencil a mouse. The pen leaves first, then the button goes down
  where the tip is, hovering or touching. If the squeeze doesn't say where the tip is, the
  button waits until it is seen. While it is held, no pen event is sent and new touches
  are ignored. A tip that was down during the squeeze sends nothing until it lifts.
- Out of reach and back somewhere else, the tip has not dragged there: the button goes
  up and down again, as a mouse that is lifted.
- A key changes nothing about the pen.
- A squeeze that begins during a stroke is ignored, unless **Squeeze during a stroke** is
  on. Then the button ends the stroke where it is, and a key goes down during it.
- It is let go when the squeeze ends or is cancelled, the touch is cancelled, the menu
  would close (see above), the pad goes, or the PC takes no more keys. Over Wi-Fi the
  release is repeated after 50, 150, 400 and 850 ms with the same event ID, unless the same
  control was pressed again. The computer orders each key and button separately.
  On a graphics tablet the resting pad says it. The PC lets go at a session's end.
- A graphics tablet session takes the middle button as a contact of its own, and no keys.
  **Move without clicking** disables the button.

What the actions are belongs to the computer. They go over the
[deck's talk](deck.md#the-pencils-quick-menu), not as key events: a graphics tablet
session has none. A computer from before the menu has none, and the iPad says that
it needs an update.

No simulator has a Pencil. In debug builds `EM_UI_PENCIL` plays one into the same
code (`PencilPlayer.swift`).

## On Linux

Open **Settings → Desktop access** and enable **Apple Pencil**. The
host creates a virtual pen through `/dev/uinput` for pressure, tilt and
hover. Your account needs permission to use that device. On Wayland,
grant remote interaction when you share the screen. Check the tablet’s
display mapping in the desktop settings if the pen lands on another
screen.

Start with the mouse on the computer’s monitor. Hover over the iPad,
then draw near each corner. The host moves the pointer to the tip on
the shared screen without adding a mouse click. **Show a ring where
the Pencil is** controls the host’s indicator. Your drawing app can
also draw its own cursor.

For a tablet that controls only the pointer, enable **Touch, mouse and
keyboard** and leave **Apple Pencil** off. On Wayland this mode still
needs `/dev/uinput`. See [Linux setup and test steps](../LINUX.md).

## On a Mac

On a Mac the Pencil is a tablet pen: pointer events that carry pressure and
tilt, with the pen entering and leaving range around them. Apps that read
tablet pressure use it; the rest see a mouse. The rules below about Windows'
pen device don't apply, and there is no graphics tablet mode. Control needs
Accessibility, as [keyboard and pointer](keyboard-input.md#on-a-mac) does.

## Clip Studio Paint setup

1. Install matching host and iPad builds with Pencil support.
2. Enable **Drawing mode** under **iPad settings** in the PC window. With an older app on one side it is
   in the iPad's own Settings, under **Apple Pencil**, and needs a reconnect. Connect the
   iPad to the PC with a data-capable USB cable and confirm the stream says USB.
3. Set the PC's frame-rate limit to 60 or 120 fps as supported by the display,
   encoder and iPad. Drawing mode requests the iPad's highest refresh rate over
   USB but respects the host's limit. Wi-Fi keeps the selected iPad preference.
4. In CSP, open **Preferences > Tablet > Using tablet service** and choose
   **Tablet PC**. This integration uses Windows Ink; it does not install a
   WinTab driver. Keep CSP and the host at the same Windows privilege level.
5. Open **File > Pen Pressure Settings**, draw several light and heavy strokes,
   and select a brush that responds to pressure. Tilt also needs a brush with
   tilt enabled for one of its properties.

Drawing mode enables remote input, ignores fingers on the canvas, and mutes
stream audio. Keyboard and trackpad controls remain available. The bar at the
top edge opens the controls, and leaves while you draw.
The mode applies at the next connection. Changed under **iPad settings**, or on
the iPad while it is connected, it makes that connection by itself. **Connect by
cable** stays as it is on the iPad. Outside drawing mode, a Pencil stroke
also suppresses concurrent finger gestures until those fingers lift, whatever
[fingers work as](keyboard-input.md#what-fingers-work-as).

Apple Pencil 1st generation, 2nd generation and Pro support pressure on their
compatible iPads. **Apple Pencil USB-C does not have a pressure sensor.** A USB
connection from iPad to PC cannot add pressure sensing to that Pencil. Hover
availability depends on the Pencil and iPad hardware.

A Pencil without a pressure sensor draws at a steady 500 of 1000, from the first
point of the first stroke. UIKit doesn't name the Pencil, so the app goes by the
readings. A Pencil with a sensor marks the first force of a stroke as an estimate
that will be updated, and its forces vary. One without was seen to report a
constant 1, about a quarter of the maximum. Any other force above 0 counts as a
sensor until the app restarts, and from then on the app sends what is measured.
iPhone Duo takes only the USB-C Pencil, so there the app starts out knowing that
the sensor is missing.
`PencilPressure` in `ios/EternalMonitor/Input/PencilRelay.swift` holds the rule
for the picture, Drawing mode, the graphics tablet and Pencil as a mouse. On the
iPad, **Diagnostics** shows what the Pencil reported for the last stroke, and the
log has the first eight strokes after each start.

Older hosts continue to receive the existing mouse-style Pencil events outside
drawing mode. A current host that cannot create the Windows pen device turns
those Pencil events into mouse input at the same position. Drawing mode shows
an unavailable message if the connected host does not advertise native pen
support. The host logs a failure to create the Windows pen device once. It logs
a frame Windows refuses the first time for each error code, with the sample's
position and the virtual screen, and the 10th, 100th, 1000th and so on time
with the count and the error code only.

## Stroke delivery and latency

The iPad uses precise Pencil positions and all measured coalesced samples. It
does not throttle them to the video's frame rate or send predicted points,
which CSP could not undo once painted. Coordinates use the same aspect-fit
rectangle as the renderer. A stroke that leaves the displayed image clamps to
its edge; a new stroke in a letterbox bar does not start drawing.

On Windows, with **Drawing mode** off, a tap lands where it began
(`host/src/input/pen_taps.rs`). The press goes out at once. The moves after it
wait on the PC while the tip stays within 1/500 of the picture's width of that
place, about 0.5 mm on an 11-inch iPad, for at most 150 ms. A tip that lifts by
then has tapped, and those moves land on the place of the press. Otherwise they
follow in order at their own places. No sample is dropped, and each keeps its own
pressure and tilt, so a stroke that begins slowly is drawn whole. A dot of less
than that size loses its shape, which is why the rule is off in Drawing mode, on
a graphics tablet, and with an iPad app that doesn't say whether Drawing mode is
on.

A tip that never left that place and ends without a lift, because iPadOS took
the touch away or the connection is gone, leaves nothing behind. Windows ignores
that a contact is marked as cancelled. It takes the end for a lift, which clicks
or, after a tip that rested, opens a menu. So the host creates a new pen device
and destroys the old one, whose contact goes with it. If Windows gives no new
device, the contact ends as it does everywhere else: marked as cancelled, where
Windows last had it.

A second tap is not moved onto the first: that would move the dots and short
lines of handwriting too. Windows itself takes it as a double-tap up to 6 pixels
away. On the reference PC that was the same at 100, 150 and 200 %, and it is
about 0.6 mm where the picture has the iPad's own pixels.

USB uses the existing reliable tunnel, TCP_NODELAY in both directions, and
single copies of input edges. A coalesced sample batch crosses the control
queue together, and already-pending framed messages can share a TCP write.
Video already uses low-delay encoding and immediate USB delivery. Drawing mode
also removes audio traffic and requests a higher video rate when available.
These reduce avoidable delays; they do not establish a measured Pencil-to-pixel
latency. That depends on the devices, encoder, canvas and brush settings.

Wi-Fi retains redundant edges and monotonic pen sample IDs. Reordered samples
cannot move a stroke backward or revive a released contact. Missing contact
edges can recover at a later sample, hover, next stroke or session reset.
USB remains the preferred drawing connection because Wi-Fi can lose samples.

## Protocol and Windows behavior

- `HOSTCAP_PEN = 1 << 4` means the host created its native pen device when
  its transport started.
- Existing `kind = 1` identifies Pencil. Input version 1 remains 30 bytes.
- Input version 2 has the same 30-byte prefix and appends `tilt_x: i16` and
  `tilt_y: i16`, in little-endian signed degrees from -90 through 90.
- Pressure uses the existing 0 through 1000 field, scaled to Windows' 0 through
  1024 range. Positive X tilt points right; positive Y tilt points down the view.
- Button bit 0 distinguishes contact from hover in version 2. Contact phases
  are down, move, up and cancel. Hover uses move to enter/update and end to leave.
- The host maps Pencil to physical desktop pixels on the captured display, then
  passes them to `InjectSyntheticPointerInput` relative to the virtual screen's
  top-left, as that API requires. Desktop coordinates are only equivalent when
  no monitor sits left of or above the primary; 0.3.1 used them directly, so a
  monitor on the left moved the pen left by its width. The host is per-monitor
  DPI aware from startup, so scaled displays use physical pixels throughout.
- Disconnect, backgrounding and view cancellation release contact. If Windows
  rejects a move or hover or cancels the contact after a display change, the
  host starts a new contact at that same sample instead of losing the rest of
  the stroke. `host/src/input/pen_contact.rs` chooses every frame from what
  Windows last accepted, so an end of contact or hover is never sent for a
  pointer Windows does not have.
- Every Pencil sample reaches Windows once, natively or as mouse input, in
  order. A stroke moves to the mouse fallback when native input cannot carry
  it: Windows rejects a down or up, or still rejects a fresh start, the pen
  device is lost, or Windows stays not ready for a whole queue of samples
  (the device is then recreated to end its pointer), or native input is
  stuck (below). The waiting samples and the rest of that stroke follow it,
  pressing the mouse at the first. Native input resumes where the next
  stroke or hover starts once the mouse holds nothing.
  The fallback is an ordered queue for `SendInput`: input Windows refuses,
  for example under UIPI, waits and is retried first at the next sample,
  refresh tick or reset, so a refused release always comes before the next
  press. Each event is placed on the virtual screen as it is when sent, so a
  display change while input waits moves it with the desktop. Native input
  waits until the mouse is idle.
- Each sample is timed from when the host receives it, and keeps that time
  in the native queue and on the mouse. A down, move or hover that has waited
  a second is dropped rather than drawn late; fresher samples behind it stay,
  and a stroke whose down went starts at its next fresh sample. An end is
  never dropped this way: an up Windows is owed goes where the Pencil lifted
  once Windows takes it (or, if that is off the virtual screen after a
  display change, ends the contact where Windows has it), and a mouse release
  stays owed while Windows holds the button. A mouse press that went stale is
  pressed again only at a later down or move of the same stroke, so ending a
  stroke Windows never saw pressed never clicks.
- Native input is stuck when Windows has accepted no frame for a second
  while ink waits, or 1.2 s while it holds a contact. The host then
  recreates the pen device once; if the new one accepts nothing within
  200 ms, the waiting samples and the strokes that follow go to the mouse,
  and the host logs it once. It tries a new device where a later stroke or
  hover starts, with the mouse idle and at most once a second, giving it
  200 ms too. Recovery is logged when Windows accepts a frame again. An up
  waiting alone never counts as stuck.
- When a session ends or another takes over, the host drops pen samples
  Windows never received and ends only the pointer Windows holds, where it
  holds it. If that place is off the virtual screen after a display change,
  Windows refuses the end, or Windows is still refusing another frame, the
  host recreates its pen device instead, which ends the pointer.
- If Windows refuses to recreate the pen device after the transport started
  with one, Pencil samples become mouse input, without pressure or tilt. The
  host asks again where the next stroke or hover starts, at most once a
  second, and
  logs the first refusal and the recovery once each. Sessions are still
  offered native pen input meanwhile, so Drawing mode keeps sending Pencil
  samples that can recover the device. If the device could not be created
  when the transport started, sessions are not offered native pen input:
  Drawing mode shows it as unavailable and sends no Pencil samples, and
  Pencil outside Drawing mode works as a mouse.
- After `ERROR_NOT_READY`, that sample and any behind it wait in order, and
  the next sample or refresh tick retries the same frame first, unless its
  sample went stale; later positions coalesce behind it. No other sample is
  dropped unless waiting makes it stale, as above. Each waiting sample is
  mapped again
  from its normalised position when it is sent, so it lands on the display
  where it is at that moment.
- A held contact remembers its normalised position. The refresh tick remaps it
  onto the current capture rect, so a still Pencil follows a display that
  moved or changed mode.
- Each session logs `Input mapping geometry` once, and again when it changes:
  the captured display and virtual screen rectangles, the pen origin, the DPI
  awareness and whether Pencil uses the native pen or the mouse fallback.
- Beyond six frames at once, pen frames go to Windows 250 µs apart. Windows
  refuses a frame with `E_INVALIDARG` (0x80070057) once a dozen or so come
  faster than about one every 100 µs. On the reference PC, 64 samples sent
  back to back lost about one frame in twenty from the 13th on, frames 50 µs
  apart about one in eighty, and frames 100 µs or more apart none. Samples
  come that fast only as a backlog, after Wi-Fi or the PC stalled; the
  backlog then drains at 4000 frames a second. The iPad sends each batch of
  coalesced samples together, at most four at 60 Hz plus the move and up
  that end a stroke, so normal drawing is never held back. A held frame
  waits in the native queue, which does not coalesce or overflow while it is
  only waiting for its spacing, and a deadline thread wakes the transport
  when it may go, so the transport never blocks. Each pass of the transport
  loop starts by sending one chunk of a held backlog that is due, at most six
  frames or about 1 ms of them, then serves one NACK answer, input or video
  frame before the next chunk, so a backlog neither holds the transport nor
  waits behind continuous video. A frame
  Windows refuses still starts a new contact at that sample, once, even if
  the new contact waits for its spacing or for Windows to be ready.
- The injector retries `ERROR_NOT_READY` for up to 2 ms because Windows can
  reject calls spaced less than its 0.1 ms timestamp resolution. If a frame
  is still refused after that, Windows' input queue is stuck: later frames
  get one attempt each until one is accepted, so the transport keeps running.
- A held contact or hover refreshes after 50 ms without a new sample, preventing
  Windows from expiring a stationary pen. Up and cancellation stop the refresh.

Rust and Swift share golden vectors for pen contact, hover and cancellation.
Unit tests cover pressure and tilt conversion, precise positioning, palm
suppression, USB sequencing, cancellation and old protocol compatibility.
The synthetic host test exercises the authenticated input transport too.

For a Windows receiver check, build `cargo build -p eternal-host --example
pen_probe` using the project's FFmpeg/Visual Studio environment, then run
`scripts/win/Test-PenInput.ps1` in an interactive desktop with `-Executable`
pointing to that executable and `-EvidenceDirectory` pointing to an empty output
directory. It confines injection to its own focused window and checks the
pressure, tilt, coordinates, stationary hold and pen release on reset reported
by GetPointerPenInfo. Windows can report a requested cancellation as an ordinary
zero-pressure pen-up, so the check asserts that contact actually ends.
`-ScreenIndex` can select another display. This does not substitute for an
actual Pencil stroke in CSP.

`scripts/win/Test-PenMapping.ps1` takes the same executable and an empty
evidence directory. It covers each attached monitor with the probe window,
taps the pen and then a touch at the corners and centre, and compares the
pixels Windows reports with the expected ones. `-WithVirtualDisplay` also
enables the Virtual Display Driver, places it left of and then above the
primary, and draws a stroke while it moves. It records the display layout
first and restores it at the end; `result.json` lists both layouts.
`-PenSequences` also records which raw frame sequences Windows rejects, and
checks that destroying the pen device mid-contact ends that contact and that a
new device then draws normally, at the centre of the probe window.

Before release, verify light-to-heavy strokes, pressure-sensitive dots, tilted
brushes, diagonals and all canvas corners on a physical iPad. Rest a palm before
and during a stroke. Test both iPad orientations, Windows display scaling,
multiple monitors, app switching and cable removal during a stroke. Record the
hardware, CSP version and measured latency rather than promising a fixed number.

Sources: [CSP Tablet PC setup](https://support.clip-studio.com/en-us/faq/articles/20210011),
[CSP pressure adjustment](https://support.clip-studio.com/en-us/faq/articles/20190228),
[Apple Pencil features](https://www.apple.com/apple-pencil/),
[UIKit drawing input](https://developer.apple.com/documentation/uikit/leveraging-touch-input-for-drawing-apps),
[Windows native pen injection](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-injectsyntheticpointerinput),
[Windows pen fields](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-pointer_pen_info).
