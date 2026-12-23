# Keyboard and pointer controls

Turn on **Touch controls this PC** under **iPad settings** in the PC window. With an older app on one side, it is **Touch controls the PC** in the iPad's own Settings. A connected host that supports keyboard input shows a **Keyboard** button beside the stream settings. The button opens the iPad keyboard and a row of PC keys. Done, Hide keyboard, and the iPad keyboard's own dismiss button close it.

The accessory row has Esc, Tab, Ctrl, Alt, Win, arrows, Home, End and Delete. Ctrl, Alt and Win stay selected for one key, then release. Tap a selected modifier again to cancel it. On narrow screens the keys scroll horizontally; Done stays visible. Text goes directly to the focused application on the PC. EternalMonitor does not keep a local text field.

A hardware keyboard sends physical HID keys, including both sides of each modifier, function keys and the numeric keypad. **⌘ key acts as** defaults to Ctrl for familiar copy and paste shortcuts. Choose Win to send the Windows key instead. iPadOS reserves Globe and system shortcuts such as ⌘H, ⌘Tab and ⌘Space, so those may not reach the PC. Keyboard layout affects physical keys and modifier shortcuts. Ordinary software-keyboard text is sent as UTF-16, including two units for a surrogate pair.

A connected mouse or trackpad relays left, right and middle buttons, wheel scrolling and hover. Pointer hover is limited to 60 updates per second. Apple Pencil has a separate native Windows Ink path with pressure, tilt and supported hover. See [drawing with Apple Pencil](pencil-drawing.md).

Opening stream settings, backgrounding the app, hiding the keyboard or losing the session releases held keys as appropriate. The host also releases tracked buttons and keys when the session ends or changes. Key edges use the same duplicate suppression as touch edges. All input sources share one event sequence, so switching between touch, keyboard and mouse does not discard unrelated events.

The host advertises `HOSTCAP_KEYBOARD`. The iPad sends KEY, TEXT and HOVER only when that capability is present. Host scan codes follow [Microsoft's keyboard input table](https://learn.microsoft.com/windows/win32/inputdev/about-keyboard-input#scan-codes), and injection uses [KEYBDINPUT scan-code and Unicode flags](https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-keybdinput).

## On a Mac

The same gestures and keys control a Mac, on the second screen or on the main display when that is what the device shows. The keyboard bar says Option and Cmd, and ⌘ is sent as Command whatever **⌘ key acts as** says. An older iPad app doesn't know it is talking to a Mac: it says Alt and Win, and sends ⌘ as Control until that setting is changed to Win.

macOS allows this only with Accessibility turned on for EternalMonitor. The Mac's window asks for it in one sentence and notices by itself when it is given. Without it the stream works and the device hides the keyboard and the touch layer; a current iPad app follows a change during a session, an older one at its next connection.

Everything held goes up when the session ends, the connection is lost, the Mac locks or goes to sleep, or the permission is taken away. macOS takes no event while the permission is missing, so what was held then goes up as soon as it is back. A held key doesn't repeat, as on a PC.

A shortcut from the on-screen keyboard presses the key that types its letter or sign on the Mac's current layout, so Cmd+A is Cmd+A on a French one. If no key types it there, it uses the key's position on a US keyboard, but a sign never becomes a letter's shortcut. A hardware keyboard's keys always keep their position. An older iPad app sends only positions.

`host/src/input/mac/` turns the wire events into Mac events and records them in tests. Only the app itself, never a test, posts them.

`scripts/e2e_keyboard.sh` types `Hi!` and Enter through the actual iPad UI, presses Ctrl+Left, and checks the complete deduplicated host injection sequence. It also checks both dismissal controls and retains screenshots. Rust tests cover the HID table, injection resolution, held-key cleanup and the transport path. Swift tests cover modifier state, text splitting, event IDs and pointer behavior. `R-input` remains the Windows check for actual application focus, coordinates and SendInput delivery.
