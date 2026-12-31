# EternalMonitor architecture

v0.3.0 keeps protocol v2. Release and hardware gate status lives in
[docs/hardware-verification.md](docs/hardware-verification.md).

## Video and session pipeline

```text
Windows desktop → DXGI capture → latest-frame slot → encoder → bounded channel
                                                       ↓
                              transport: session + links + NACK history + ABR
                                      ↙                            ↘
                               UDP datagrams                 framed USB tunnel
                                      ↘                            ↙
                                  iPad MediaLink → MediaDatagrams
                                       ↓                ↓
                                 FrameAssembler     ControlChannel
                                       ↓                ↕
                                 VideoToolbox       input / reports / clock
                                       ↓
                                 Metal NV12 display
```

Capture, encode and audio have dedicated threads. Capture publishes the latest
raw frame; a slow encoder skips obsolete raw frames. The encoder copies into its
own input buffer and releases capture's reference for reuse. Encoded access
units use a bounded channel: silently dropping an arbitrary encoded P-frame
would corrupt the GOP. The USB sender instead drops whole access units, the
newest first, and requests an IDR with backoff, keeping its queue bounded. It
finishes the frame it is writing, and a keyframe replaces queued frames only
when it cannot fit behind them.

On an HDR mirror, DXGI can supply FP16 scRGB. The host normalizes it to the
source display's SDR white level and rolls off the brightest values before
the regular SDR encode path. Allocation failures fall back to standard
duplication for the rest of that capture session. The Performance page
reports HDR conversion only when a frame actually took that path.

DXGI compares repeated presents byte for byte before skipping them. After
an NVENC key picture, an unchanged desktop can get one follow-up frame
after 90 ms. H.264 NVENC on the Direct3D BGRA path uses P3 up to four
megapixels and 60 fps. Set `ETERNAL_NVENC_PRESET=p1` to retain P1.
Before the first bitrate change, six seconds of sustained clean Wi-Fi
traffic can qualify for one earlier increase.

DXGI captures the selected desktop rectangle and composites the cursor. Synthetic
capture supplies a deterministic moving pattern and an encoded frame counter on
macOS and in tests. Unless someone picked another input, NVIDIA's encoders take
BGRA and convert it on the graphics card, and every other encoder takes YUV420P
(NV12 on Quick Sync).
BGRA and Auto check the selected codec's advertised formats; software x264
stays YUV. Windows converts with swscale, which reads the capture buffer
directly (capture pads it by FFmpeg's 64 bytes); the macOS development path uses a tested Accelerate conversion with a
swscale fallback.

The supervisor owns pipeline generations, exit reports, watchdogs, backoff and a
restart-storm brake. Driver calls that can block for good (D3D11 device creation,
DuplicateOutput, NVENC/AMF/QSV, libx265 and libopus opens, the VDD tasks, the graphics card
read behind the second screen's decisions) run under limits in
`stall.rs`: a call past its limit takes that call's error path, is logged once as
`stall=<call>`, and its thread is abandoned; its late result is released there.
The transport never waits for that graphics card read: it decides from a snapshot
refreshed on its own thread, and a missing, stale or timed-out one counts as no evidence.
The client session outlives an encoder/capture restart. A new
stream epoch resets assembly and requests a fresh keyframe. The iPad keeps one
VideoToolbox session per format, sniffs the bitstream codec, and renders NV12 with
Metal using aspect-fit geometry.

The host offers 30/60/90/120 fps. When HELLO2 includes a preference, the effective
rate is the lower host/client value. The iPad requests 30/60/120 fps. A requested
rate is not a claim about achieved decode or panel refresh rate.

## Wire protocol and transport links

The v2 prefix remains eight bytes: EM magic, version, type, flags, reserved byte
and body length. Video uses the existing 32-byte header with session, epoch,
frame/fragment sequence, keyframe flag and capture timestamp. Repair adds a flag
without changing the prefix. New packet types require negotiated capability bits;
optional control tails are append-only and decoders tolerate trailing bytes.
Rust and Swift share golden vectors and stable packet-type registry tests.

| Message | Purpose |
| --- | --- |
| HELLO2 / HELLO_ACK | Nonce-idempotent session setup, capabilities, device/screen information, preferences and pairing credentials |
| HEARTBEAT / STREAM_CONFIG | Host liveness and current codec, resolution, rate and bitrate |
| RECEIVER_REPORT | Cumulative fragment/loss/repair counts, queue depth, jitter and audio statistics every 500 ms |
| NACK | Missing fragment indexes for a specific session, epoch and frame |
| KEYFRAME_REQUEST | Recovery after repair expiry or decoder error |
| PING / PONG | Min-RTT clock estimate for end-to-end latency |
| INPUT_EVENT | Normalized mouse/touch events, HID keys and UTF-16 text |
| POINTER_SHAPE / POINTER_STATE | The Mirror's pointer image (chunked premultiplied BGRA and an invert mask) and its position, at most once a frame budget, for an iPad that draws the pointer itself (feature bit 5, host capability bit 6); the video then leaves the pointer out. The Second screen does the same when the running virtual display driver started with a hardware cursor (as the host's settings file sets it), which the host knows from its record of that start (boot and device arrival); a pointer image larger than that cursor's caps stays in the video. When the host can't tell, it does as 0.3.4: no pointer messages, and the pointer in the video. |
| DEVICE_STATE / DEVICE_ASK | The device's own settings as kind and value pairs, sent after each change and with every heartbeat, and the changes the PC's user asked for, repeated until the device has read them (feature bit 11, host capability bit 12). The device decides and answers with what it has; a PC that isn't paired hears no settings and can change none. Unknown kinds are skipped, so a new setting needs no new message |
| Audio | Sequenced Opus packets with discontinuity and capture timing |
| BYE | User, background or shutdown teardown; the host ending a silent session |

One session owns the active link. Another device receives Busy; a reconnect from
the same device supersedes its prior session. Duplicate accepted nonces replay
the same ACK. All established-session traffic is session-id gated. Reports/input
maintain liveness. After 3 s of silence a client that had a picture is held:
its input is released and another device may connect, but the stream goes on.
Anything from it resumes the session; at 10 s the host ends it with a BYE. A
client that never had a picture ends at 3 s. The managed virtual display goes
10 s after the silence reaches 3 s unless the iPad has come back.

UDP carries video, audio and control on the same socket. The iPad's established
Network.framework backend remains the default. A selectable BSD backend uses a
nonblocking socket, enlarged receive buffer and dispatch-source burst draining;
both feed the same datagram classifier and assembler. Local burst measurements
did not show a reason to change the default before physical iPad testing.

For USB, the host's `transport/usbmuxd.rs` client connects to Apple's service at
127.0.0.1:27015 on Windows (the development Mac uses its Unix socket). When no such
service answers on Windows, `transport/cable/` reaches the iPad by itself. Either way the host discovers
a device and requests a tunnel to iPad port 9877. The app listener binds only to
loopback. EMLINK v1 starts with an eight-byte preamble, then a little-endian
16-bit length and each existing datagram; invalid lengths over 1400 bytes fail
before allocation. Host video queues are limited by whole-frame count and bytes.

ConnectionManager switches to an authenticated physical USB link when available,
tears down the old session, and returns to a remembered WiFi target after unplug.
Manual Disconnect pauses automatic USB attachment. Loopback fixtures prove this
state machine and framing, while the cable/trust/device-service path still needs
a physical iPad.

## Browser viewer

Built with the `browser-viewer` cargo feature, which shipped builds leave off,
the host also serves a page on TCP port 8787 (`ETERNAL_BROWSER_PORT` changes
it). A browser on the network views and controls the PC there over WebRTC.

```text
browser ── HTTP ──▶ browser/server ── offer ──▶ browser/peer (WebRTC)
                                                      │ login, then
                                                      ▼
capture → encoder → transport ◀─ transport/browser ─▶ browser/session
```

- `browser/server.rs` serves the page's files (`browser/page/`), compiled in, and
  answers its offers.
- `browser/peer.rs` is one browser's connection: `str0m`, which does no I/O, and
  the UDP socket its task drives it with.
- `browser/session.rs` logs the browser in over the data channel and then passes
  pictures, audio, input and reports between it and its link.
- `transport/browser.rs` is that link. The session treats a browser as any
  client: one device at a time, reconnects, holds, restarts, Second screen, input
  checks and goodbyes are the same code. Control and audio cross it as the usual
  datagrams, video as whole access units.

A browser needs pairing, also to watch, and its view lasts as long as the pairing
does. It uses the code the PC shows, or a credential from an earlier login, which a
new pairing token ends. With pairing off, the page asks to turn it on.

Connecting and logging in happen on a thread of their own, and views run on others,
apart from the stream's. When the Listen on network changes, the page moves and
views on the old one end. If the port is taken, the log says so and only the viewer
stays off.

A browser gets H.264, starting at a keyframe. Twice a second the page passes on the
browser's own statistics. They become RECEIVER_REPORTs, so the bitrate follows a
browser's losses as it does an iPad's, and they show the page is still there. The
libraries' own log lines are never kept.

`host/tests/browser_viewer.rs` runs the host against a WebRTC peer.
`scripts/browser_viewer_check.js` runs the page in Chrome, WebKit or Firefox, by
hand. Neither covers real Wi-Fi or a real display driver.

## Camera

An iPad or iPhone supplies a camera on Linux and Windows 11. Its pictures and messages
are the bodies of a private connection's records, so there is no camera without
one. On a Mac and on Windows 10 there is no such camera, and the app doesn't
mention one.

```
iPad camera → CameraEncoder → CameraSender ─ private connection ─▶ camera/receiver
camera/receiver → camera/fit → shared memory → camera DLL → Windows' camera service → programs
camera/receiver → camera/fit → PipeWire video source → linked viewers
```

- `camera/` is the DLL that Windows' camera service loads. It hands programs the
  host's newest picture in 1920x1080, 1280x720 or 640x480, or a still one while
  there is none. It makes no connection and starts nothing.
- `proto/src/camera/` has what the sides say to each other (`wire.rs`), the spare
  pieces (`spare.rs`) and the still picture (`still.rs`).
- `proto/src/camera/feed.rs` lays out the memory they share: three places for
  each size, so that a program never waits for the host nor sees half a picture.
  The other section tells the host which size a program takes.
- `host/src/camera/pc_camera.rs` makes the camera for this user with
  `MFCreateVirtualCamera`. It stays in the programs' lists while the app is
  closed, and shows the still picture then. With Camera for video calls off in
  Settings it is in no list. On an ARM PC Windows' service can't load the DLL:
  there is no camera then, and Settings says so.
- `host/src/camera/linux.rs` publishes a PipeWire NV12 video source while
  enabled. Viewers negotiate one of the same three sizes. Each reader's
  identity combines the source connection and the reader's object serial.
  The source requests a registry sync before each frame. When it learns
  that readers changed, it invalidates pending draws, flushes the stream
  and requires approval for the current set. An unidentified reader blocks
  live frames. Stop, stale pictures and pending requests show black. A
  replacement source needs fresh approvals even if the server reuses the
  same serials. The host writes only to buffers it has dequeued. PipeWire
  controls delivery after queueing. A sync covers earlier events and cannot
  make the next handoff atomic with a new link or revoke a delivered frame.
- `host/src/camera/wishes.rs` decides whom to ask. A program has taken pictures
  for a second without a break: every device that may is told its name, and asks.
  The first yes wins, and holds for that program. No message starts a camera: the
  PC says what is wanted, and a tap on the device does the rest. A program that
  opens the camera again within three seconds keeps it, and another one asks.
- `host/src/camera/words.rs` writes under the still picture what the person can
  do, while no device is there and while one asks. Others in the call may see it.
- `ios/EternalMonitor/Camera/` asks, takes, encodes in hardware and sends. It
  stops when the app leaves the screen, when the program lets go, and three
  seconds after the PC falls silent. The question, camera status and Stop are in
  a window of their own over everything else. Tap the compact status to see
  the preview and switch cameras. With its own switch
  off the device tells the PC so and asks nobody.

On Windows, only programs of the user running the host get the picture or
trigger the question. Windows tells the DLL which program opened the camera, and the DLL
passes its process on. The app asks Windows whose that is, and names in the
shared memory the one program that may see. Windows' list of who uses the camera
shows a program that joins later: with another user's in it, or one that Windows
says nothing about, everybody gets the still picture. Programs that have the
camera at the same time all get the same picture: Windows doesn't tell them apart.
When the one with the yes ends, the next is asked about.

The virtual camera keeps one decoded picture for presentation. It can hold
an early picture for up to 24 ms. A newer picture replaces it without
postponing delivery. Control and repair messages go through immediately.
The service checks consent again before publishing. The Windows monitor
counts delivered frames over the last second without saving any images.

Stop is behind nothing. On the device no byte leaves after the tap, while the
camera itself may still be closing. On the PC it goes past the pictures that wait,
and is told three times within 60 ms because one may get lost. A picture that is
100 ms late isn't shown, and with 250 ms of them waiting the PC starts over. A
camera that gives no picture for five seconds is off, and both sides say why.
While one is on, the tray icon has a red dot and its window has Stop.

Every eight pieces of a picture have a spare one, from which the PC makes any one
of them that is lost. A piece that is still missing after 5 ms counts as lost, not
as out of order, and is asked for again. The PC waits for it for 80 ms, and up to
200 ms where the measured way there and back is long: a call is better in time
than complete. A picture that builds on a lost one is never shown, and after a gap
comes one that stands alone. The PC asks only so often of a device that sends
nothing but broken pictures. Its report counts what was missing at the first try.
Up to 2 % the picture may get better, over 10 % it gets less, and so it does when
asking again wasn't enough: first fewer bits, then 720 lines instead of 1080, as
also when the device gets warm. Never more than 8 pieces go at once, so that the
second screen goes first.

Setup registers the DLL, on Windows 11 with an Intel or AMD processor. It gives
it a name from its contents, because Windows' service holds a used one for up to
a minute: an update puts the new one beside it and changes where the class
points. Uninstalling takes the camera, the class and the DLL away, also when an
older Setup's uninstaller does it or a first install fails.

`cargo run -p eternal-host --example test_camera -- start` shows a moving picture
without a device, where the DLL is registered.

## Loss repair and adaptive bitrate

The host retains exact first-transmission datagrams in a per-session history,
bounded to 96 frames and 12 MiB. NACK replies change only the retransmit flag;
indexes, fragment counts and epochs must match. A fragment is resent at most
once per 5 ms. Repairs bypass first-transmission fault injection and are
serviced while a paced keyframe is waiting.

The iPad holds up to eight frames behind an incomplete one, for an RTT-aware
8–25 ms repair window. It requests each missing fragment as soon as a later
fragment shows the gap and retries once after its RTT plus 5 ms. A NACK names
at most 64 fragments, so a wider gap takes several. The window
counts only time in which traffic flows: it stops while media is silent for more
than a frame period, or while no repair arrives for any frame although a request
is overdue, by at most 100 ms per frame. The iPad retires expired frames and
drains completed frames in order. Reported repaired and unrecovered counts
remain separate. Keyframe requests remain the fallback for expiry and decode
errors.

ABR uses the host's 4–50 Mbps ladder under the user's ceiling. Unrecovered loss,
repair pressure, jitter and receive/decode queues can lower bitrate; sustained
clean reports permit an increase. It uses report deltas and resets on epoch
changes. A bitrate change reopens the encoder and forces an IDR. Packet pacing
bounds keyframe bursts without blocking urgent control repairs.

## Audio

WASAPI loopback captures the Windows default render endpoint. Endpoint or format
changes reopen capture; failure disables audio with a visible status instead of
killing video. The portable source produces a known 1 kHz tone and silence gaps.
FFmpeg resamples to 48 kHz stereo and encodes 20 ms Opus packets at 128 kbps. Audio
is sent only when the host setting and client WANTS_AUDIO capability both allow
it. UDP audio is unpaced; USB uses the existing frame wrapper.

On a Mac, ScreenCaptureKit gives everything the Mac plays except EternalMonitor's
own sound, with the Screen Recording permission the picture needs anyway. The sound
stays on the Mac until the user chooses the device.

While the device has the sound, the computer is silent, or plays too if the user
wants both. A Mac is silent unless told otherwise. A PC is silent only for a device
that says that it plays the sound (`SCREEN_SOUND`, or `sound` in a browser's word),
so with an older app it plays as before. New installs move the sound; settings from
before the choice keep both. [Why another process does it](docs/decisions.md).

The iPad builds libopus from the pinned Swift package and uses one decoder path
on simulator and device. A bounded jitter buffer starts at 60 ms, grows to 120 ms
after repeated underruns and shrinks after sustained clean playback. Missing
packets use Opus concealment; compact quiet packets and DTX gaps do not count as
network loss. AVAudioSourceNode supplies Float32 audio to AVAudioEngine. Muting
leaves video connected.

FFmpeg's low-delay CELT mode does not provide SILK in-band FEC or a working DTX
AVOption. Quiet periods use explicitly reset, compact Opus silence packets.
[Audio codec notes](docs/audio-codec.md) record the decision and fixture tests.

## Pairing and input

Pairing is required by default. A random 128-bit host token authenticates known
iPads; a six-digit code authorizes first contact and rotates after success. Five
failed attempts per source IP in a minute trigger the cooldown; the tracking map
is bounded. Ten wrong codes from all addresses in ten minutes pause code pairing
and change the code. Only a new pairing's ACK carries the token. QR links include
the token. The iPad stores learned credentials in Keychain, clears rejected stale
tokens, and offers Forget paired hosts. USB trusts physical access. Between
versions 0.4 and newer the connection is encrypted with a key of the device's
own; with an older version on either side, video, audio, input and pairing
credentials are not confidential on the network.

Touch coordinates are normalized within the displayed video, excluding letterbox
bars. The host maps them through the captured output rectangle onto the Windows
virtual desktop. A pure gesture machine handles tap, drag, two-finger scrolling
and hold/right-click. A separate Pencil relay sends precise, coalesced UIKit
samples without a movement throttle or predicted points. The host creates one
native PT_PEN device and injects pressure, signed tilt and hover with
InjectSyntheticPointerInput. Pen coordinates are physical desktop pixels;
mouse coordinates retain SendInput's normalized virtual-screen space.

HOSTCAP_PEN advertises successful native device creation. Input version 2
appends two signed i16 tilt angles to the 30-byte input body. Version 1 remains
byte-compatible. Pencil sample IDs reject duplicates and reordered packets;
session reset cancels any active pen contact. Drawing mode ignores fingers on
the remote canvas, mutes audio, and requests up to the iPad's maximum refresh
rate on USB, still capped by the host's setting. USB input uses TCP_NODELAY,
one dispatch per coalesced batch, and no redundant edges. See
[the pen input contract](docs/pencil-drawing.md).

Keyboard events carry USB HID page 0x07 usages, mapped to Windows scan codes and
extended-key flags. Text carries UTF-16 units for SendInput Unicode events.
Pointer buttons and hover share the same session gate. Edge duplicates carry
one event ID, and disconnect releases held keys/buttons. The on-screen keyboard
has sticky modifiers and navigation keys. Command maps to Ctrl by default, with
an opt-in Win mapping; iPadOS retains its reserved shortcuts.

## The deck

Buttons on the phone or tablet that act on the computer. The computer owns the
pages, asks its sources what each button is and does, and tells the device what
to draw; the device sends which one was pressed. Only a paired device has them.
[docs/deck.md](docs/deck.md) has the file, the messages and how to add a source.

## Host integration and verification

The installer registers SYSTEM VDD enable/disable tasks and grants ordinary
Users read/execute permission. The host starts a virtual display only for a
connected client, writes the requested mode first in VDD XML, and reports actual
task failures. Setup and the host log the active display paths around every
driver change; when a change leaves the PC without any real screen it had, they
re-apply the saved layout once, else switch to "PC screen only" if the built-in
panel was on (`display_guard.rs`, `display-guard.ps1`). At runtime the host also
acts while the virtual display is still on: a turn on that leaves it alone
switches Windows to "Extend" (else the saved layout or "PC screen only"), and a
turn off never runs while it is the only screen, until Windows ends the session.
On a hybrid laptop whose panel the virtual display takes away until a restart
(Windows withdraws its target while the lid is open), it tries nothing and
keeps the display on while the host runs; the turn offs at start-up, quit and
in the failure reporter run, so the restart starts without it. Second screen
mirrors there until the user chooses it again. It also ships a UDP
firewall rule. Runtime upgrade, task-ACL and
uninstall checks remain hardware gates.

The Windows host keeps a snapshot of the physical desktop in memory for
one successful virtual display enable/disable cycle. On disable it waits
for Windows to load the returning layout. If the same primary ran at the
same rate before and during extension, but now runs slower on the original
layout, the host tests the original rate and verifies the result before
saving it. A temporary higher rate can be restored for the session only
when the extended profile confirmed it and the old saved rate returned.
This check shares the driver turn with the topology change.

mDNS advertises `_eternaldisplay._udp` with version/protocol/platform metadata,
refreshes without an unregister gap, and sends goodbye on exit. Manual IP and QR
remain alternatives. Logs rotate through the current session and two prior files.
An optional background update request runs at most once per day with a three-second
timeout. The GUI shows current client/link, codec, repair/loss, audio and fallback
state; 0.36 egui snapshots cover representative views.

Pure Rust/Swift tests, golden vectors, encoded-stream integration tests, native
UI tests, the simulator matrix and RSS/FPS soaks provide complementary checks.
Windows builds compile every platform-specific path; the interactive reference-PC
campaign proves DXGI, hardware encoders, WASAPI, SendInput and installer behavior.
The physical iPad runbook covers device decoding, cable trust, LAN discovery,
latency/input feel and ProMotion. None of those hardware results are inferred
from a compile or simulator pass.

## Microphone return path (experimental, Windows and Linux)

Only a streaming v3 session with screen and camera rights can carry microphone
data. The camera right has always stood for pictures and sound of the device's
own, so existing pairings need no new right. It only opens the way: the iPad
independently requires microphone permission and consent for the paired host
identity, and the host cannot turn capture on. A companion, deck-only, held or
unsealed connection gets no offer.

| Sealed type | Sender | Body |
| --- | --- | --- |
| 0x66 | Windows | Version 2 and availability bit, one byte each, then the little-endian u32 PC Stop count, refreshed about once a second |
| 0x67 | iPad | Little-endian u32 frame count and 441 mono signed little-endian i16 samples at 44.1 kHz |
| 0x68 | iPad | Version 1, one byte, ends the stream |
| 0x69 | iPad | Version 2, one byte, says that the app can send a microphone and understands the Stop count |

The iPad repeats 0x69 once a second until the first offer, at most ten times in
a session. It takes no HELLO2 feature bit, as those are used up. Windows offers
nothing to a session that has not said it. Both sides drop types they do not know,
so with an older peer nothing further is sent.

Stop and Pause advance the count even if the device has switched to a cable
before Windows can withdraw the old offer. The device compares the count
only for the same paired PC across an internal restart or handover. A change
ends capture and requires a tap even when the new offer is already available.
An explicit disconnect clears that comparison. The count never grants consent.
Both apps must understand version 2 for the microphone to be available.

UDP can deliver records out of order, so samples and stops are ordered by the
counter of their sealed record, which also covers a hold. Whatever is older than
the newest one heard is dropped. Late samples cannot restart a stopped stream,
and a late stop cannot end one shared since. On Wi-Fi the iPad sends the same
sealed Stop record again after 30 and 90 ms, so each copy has the original
counter. The iPad orders offers the same way.

The iPad stops sending after three seconds without a valid offer. A late
renewal cannot revive an expired capture. Going into the background, ending the
screen session or stopping locally ends capture. A new automatic choice is
persisted only after permission and engine startup succeed. Stop survives a
transport handover and settings renegotiation. A deliberate disconnect allows
the next connection to use the saved preference. The live microphone control
shares the camera's top window so neither consent dialog hides the other Stop.
Both hosts bound the queues and discard audio on inactivity even if the stop
packet is lost. Windows offers to take audio only after a worker has loaded
the optional PortAudio runtime and found the Steam Streaming Microphone, as a
WDM-KS output and as an active recording device. A failed check is repeated every
30 seconds and at once with Try again. One that takes over ten seconds counts as
failed. The worker opens only that WDM-KS output. Each share has its own stop
flag, checked by the output callback independently of the worker. The receiver
reports live only when callbacks pull audio and withdraws its offer if output
stalls for three seconds. A blocked driver never causes a second output worker
to start.

Linux offers a virtual mono PipeWire source after a microphone check or a
capable private screen connection. It waits for PipeWire to publish the
node before reporting it ready. The desktop session manager and each
recording app choose the input. The host never asks to change the default.
Any local app with permission to record that input can hear the share.
The same node provides silence before the first share, on mute, after
Stop and between sessions, so a selected input can stay connected.

The shared output callback discards queued packets older than 160 ms, even
after a partial read or a driver stall. It measures how much audio remains
when each burst arrives. When the input and output clocks drift apart, it
stretches or trims at most one sample per 1,024 on average. There is no
speaker fallback, additional listener, pairing secret or audio file.

**Mute on PC** closes the playout gate and discards incoming samples while
still advancing the sealed counter. Capture continues on the iPad.
**Stop** immediately closes the output gate and withdraws the offer. The iPad
ends capture and sends Stop. The host offers again after that acknowledgment
or three seconds without microphone packets. Starting again in the same
connection takes a new tap on the iPad. **Pause microphone** blocks offers
until **Continue**.

Playback and recording share an AVAudioEngine so voice processing can use
PC sound as an echo reference. Microphone setup and teardown run in order on
a serial queue. Stop closes the packet gate immediately. A late open or
restart cannot start a new share or interrupt its replacement. The iPad
tries to resume a stalled input, rebuild it and fall back to original audio
before ending the share. Each attempt checks the current permission to send.
Ten seconds of healthy audio restores the retry budget. The input meter stays local
to the iPad. The host measures output separately, after filtering low
frequencies, adjusting speech gain and limiting peaks. The camera and
microphone have independent presentation clocks.
