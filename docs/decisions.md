# EternalMonitor technical decisions

## Language choices

### Rust for the Windows host

- Good fit for a multi-stage capture/encode/transport pipeline
- Works well with `tokio`, `windows`, and `ffmpeg-next`
- Keeps the host codebase native and low-level without switching to C++

Rejected: C++ (more binding and build overhead for this repo shape), C#
(wrong fit for the native graphics and transport path).

### Swift for the iPad app

Direct access to VideoToolbox, Metal, Network, and UIKit/SwiftUI.

Rejected: React Native / Flutter. Wrong fit for this decode/render stack.

## Capture

### DXGI Desktop Duplication, CPU readback

The practical Windows desktop-capture API. The pipeline does one full-frame
copy (staging-texture readback into a recycled `Arc` buffer) and composites
the cursor on the CPU. Dirty-rect metadata is queried but not yet used for
partial encode. A zero-copy GPU path (capture texture straight into the
encoder) remains future work; measure first, because after the v0.2.0
hot-path work the readback is no longer the dominant cost at 1080p60.

## Encoder

### `ffmpeg-next` pinned to FFmpeg 7.1, multi-vendor hardware encode

The host detects the GPU vendor via DXGI adapter enumeration and walks a
vendor-preferred chain (NVENC / AMF / QSV, then libx264) with per-encoder
low-latency options. FFmpeg is pinned to 7.1 everywhere: the Windows DLLs,
CI's downloaded SDK, and Homebrew `ffmpeg@7`. The bytes tested are the bytes
shipped. Upgrading to 8.x is deliberately a separate change now that the E2E
harness exists to validate it.

AMF is the fragile path (startup keyframes without parameter sets, strict
VideoToolbox level requirements). Its guards were developed against real
hardware and get preserved verbatim through refactors.

### H.264 baseline default, HEVC opt-in

Baseline H.264 is the simplest compatibility target for VideoToolbox
startup. HEVC ships behind a host setting ("Prefer HEVC") until it has been
proven on each hardware encoder. Negotiation requires both the setting and
the client's advertised decode capability, and any HEVC open failure falls
back to H.264 silently.

### Encoder reconfiguration = session reopen

Hardware encoders ignore bitrate pokes on an open context, so every real
change (ABR rung, slider, codec switch) reopens the encoder session (50 to
200 ms, same stream epoch) and forces an IDR. The old per-frame
`apply_bitrate` call, which silently did nothing on NVENC and AMF, is gone.
The GUI value is now the ABR ceiling and is labeled accordingly.

## Transport & protocol

### Protocol v2: raw Annex B over custom UDP framing, one socket for media and control

v2 replaced the v1 format (FlatBuffers `FramePacket`, a 16-byte fragment
header, and a fire-and-forget `ETERNALHELLO`) as a clean break. Both sides
ship together, and each side recognizes the other's legacy traffic well
enough to say "update the other half". The break was the point: v1 had no
version field, no session identity, and no back channel, so compatible
evolution wasn't possible.

- FlatBuffers removed. The only dynamic field was the frame payload itself;
  width, height, and codec belong in the control plane (STREAM_CONFIG). So
  media is a fixed 32-byte header plus raw Annex B. One less serialization
  layer on the per-frame hot path, one less parser to fuzz.
- No app-layer checksum. UDP's checksum plus magic/version/session checks
  and strict length validation catch stray and truncated datagrams. A
  corrupted-but-valid datagram costs at most an artifact until the next
  keyframe, which the recovery path requests anyway. A CRC would tax every
  packet to protect against the rarest failure with the mildest
  consequence.
- FEC deferred. Consumer-WiFi loss is bursty, which single-XOR parity
  handles poorly. Pacing, keyframe recovery, and ABR carry v0.2.0; packet
  types and flag bits stay reserved for FEC if measurement ever justifies
  it.
- Client liveness is its receiver reports (500 ms cadence) rather than a
  dedicated heartbeat message. The reports must flow anyway to drive ABR.

Rejected: TCP (head-of-line blocking), WebRTC (too heavy), RTP/RTCP (we
would use a fraction of it and still need custom extensions for input and
config).

### Adaptive bitrate on the host, signals from the client

The host owns the ladder because it owns the encoder; the client just
reports what it sees. Loss or keyframe-request pressure steps down,
sustained clean reports step up, and the GUI slider caps the ladder.

A slow Wi-Fi loses little at first: it queues. The reports name the newest
picture that has begun to arrive, so the host knows from its own clock how
long pictures wait, with any client. The client sends them on a beat, so the
host also knows when a report itself was held up. When the wait grows, the
bitrate goes straight to what arrives, and only keyframes are repaired
meanwhile, because everything sent again waits in the same queue. A queue
that stays for three seconds costs one step, and no second one before the
bitrate has gone up again. If pictures wait as long after the step, it is not
the host's queue: a longer way, a VPN, or other devices that fill the access
point. Then the host gives the step back and counts that wait as normal, until
there was none for 30 seconds. A step up that ends in such a queue is tried
again after 30 seconds, then 60, then 120.

While Wi-Fi rests for a moment, what arrives says nothing about what it
carries. So after a hiccup of up to three seconds, once pictures are in time
for as long as they were late, the bitrate goes back to one step below what
it was, in one go. After another one within 30 seconds, and after a longer
wait, it climbs a step at a time, as after any loss.

## Discovery

### mDNS/DNS-SD, best effort, manual IP as the guaranteed path

The host advertises `_eternaldisplay._udp` (TXT: `version`, `proto=2`,
`platform`, `name`), re-upserting every 60 s. The v0.1.x refresh unregistered
first, which created a periodic discovery hole. Exit sends goodbye packets.
On a Mac, macOS announces the service (`dns_sd.h`) and the app has no
responder: a second one that answers for the Mac's own name makes macOS rename
the Mac. Devices read the name from System Settings, not the host name.
Multicast-filtering networks still exist, so manual IP and the QR code stay
first-class.

### A computer has two names

The network name finds it: it is in the Bonjour service name and in the
HELLO_ACK, and iPads keep pairings and saved addresses under it. The other
name is the one its owner gave it, only for showing. It is the TXT entry
`name`, and a COMPUTER message at the start of a session and with each
heartbeat to a device with `FEATURE_COMPUTER`, for a cable and for a rename
in between. So a rename breaks nothing, and older apps go on with the network
name. Both sides cut the shown name to 40 characters, take out line breaks and
direction marks, and refuse one without a visible character. That rule is
`eternal_wire::name`, and `proto/testdata/names.txt` holds the device to it. A
device's own name, changed on its page in the window, follows it too, and has 64
bytes at most: HELLO2 has no room for more. The device remembers the computer's
name with its kind, also from `platform`, for when the computer isn't there; its
list shows what each service announces. One that says neither is shown as
before. Two of the same name and kind have the network name beside them
everywhere.

Until its owner changes it, a Windows PC is called after its account's first
name ("Sam's PC", or "Sam's laptop" with a battery), and a Mac as in System
Settings. An account that may be nobody's, or whose first name can't be told
from the family name, leaves the network name. The name is announced without
asking; the box to change it says who sees it. On a Mac the rename changes
the TXT record of the service macOS announces (`bonjour.rs`), never the
service itself.

## Virtual display

### Bundled third-party Indirect Display Driver, managed on demand

The extended display drives the bundled
[VirtualDrivers/Virtual-Display-Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver).
Its MIT license is verified, and its license text ships in the installer
next to the driver. The host doesn't run elevated, so the installer
registers two SYSTEM scheduled tasks (enable/disable) that the host
triggers via `schtasks`, avoiding a per-toggle UAC prompt.

Setup installs the driver package itself (`installer/scripts/vdd-driver-repair.ps1`).
Up to 0.3.8 it ran the vendor's 25.05.03 setup, and 26.12.3 has none. Windows
[asks about each package](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/signature-categories-and-driver-installation)
from a publisher the user hasn't chosen to always trust, so running the old
setup and then adding the new package would ask twice.

A working installation keeps its current driver. Setup considers switching
an older driver only after the host records at least two qualifying failures
for that version since the last working picture. Setup ignores incomplete
records and failures from other versions. A missing monitor alone on Windows 10
does not count. The PC must have one disabled device that EternalMonitor installed.
Setup skips the switch after a built-in panel disappeared or when several
graphics cards share a PC with an active built-in panel. See `Get-KeepReason`
for the checks when Windows cannot identify the hardware.

The new driver must start and show a monitor. If that fails, Setup tries to
restore the earlier package from the Windows driver store. After a failed
rollback or a pending restart, Setup tries to turn the virtual display off
again. Installing an older version of the app is a separate operation and
can leave the newer driver in place.

Repairing a PC with no working device is a different case. Setup uses our
previous package if Windows still has it and can use the bundled one if it
is gone. When another app owns the driver, Setup leaves it alone. If that
driver is unavailable, an in-app update can still finish. When run manually,
Setup asks the user to repair the app that installed the driver.

Setup writes each change to `driver\setup-record.json` before it makes it: the
unfinished step, the device and packages it added, and a package that was refused
or failed. So the next Setup finishes or takes back what a crash or restart
interrupted, and Uninstall removes only what Setup added. For an install up to 0.3.8
Uninstall also removes what the vendor's setup added, by name. Windows' prompt and
its driver tools have no time limit, so each driver step runs under one
(`vdd-run.ps1`, six minutes where Windows can ask), and a step that runs out of
time is taken back. In-app updates don't try a refused or failed package again,
unless the prompt was answered after its deadline. Running Setup by hand does.

- Enabled only while an iPad is connected. Disabled on exit, target change,
  startup, panic, and 10 s after client loss (the v2 liveness signal finally
  made idle teardown possible; the grace period lets a quick reconnect keep it).
- The iPad mirrors the primary display while the virtual display starts, and
  the stream restarts onto it once it attaches. That capture must deliver a
  real image within 5 s; a display that fails to duplicate or only times out
  goes back to the mirror and counts as a failed start. The 5 s run from the
  switch, across any pipeline restart meanwhile. Capture never waits for the
  driver: one worker thread makes every change, in order, and quitting stops
  it before its final Disable. The iPad gives up 10 s after
  the handshake without a frame, which a slow Enable task plus the attach wait
  could exceed. With the mirror showing meanwhile, the display has 30 s to
  attach after the Enable instead of 10 s. A start that fails is remembered
  until the user clicks Try again, restarts the stream or changes the mode,
  so reconnects mirror instead of toggling the driver again. The host changes the driver at most
  once per 10 s on its own.
- Before enabling, the host writes `vdd_settings.xml` so the virtual
  display offers the iPad's native landscape resolution and refresh. There
  is an opt-out in Settings. The worker also names the main screen's
  graphics card there just before each Enable, the driver's only way to pick
  a card, and replaces only a name it may: on a driver Setup installed, an
  empty or `default` one, or its own last one. A start that fails, and a
  second screen that shows no picture, log a display snapshot while the
  display is still on, with the card the driver rendered on.
- A first-party signed display driver remains a long-term goal.

## Input relay

### Normalized coordinates on the wire, a pure gesture machine on the client, `SendInput` on the host

Touches are normalized over the displayed video (letterbox-corrected), which
makes the wire format resolution-independent. Tap-vs-drag-vs-scroll
disambiguation is a pure state machine: tap clicks on release, a drag
commits after slop, and the Pencil presses immediately because ink can't
wait out a disambiguation window. Edges are sent twice with one event id and
deduped host-side, which buys loss tolerance without retransmit machinery.
Injection maps through the captured output's desktop rectangle, so
multi-monitor and virtual-display layouts land clicks on the right screen.

### Fingers as a touchscreen say how they are, not what changed

With **Fingers work as** on Touchscreen, the iPad doesn't interpret anything.
Each `FINGERS` message names every finger that is down and those that lifted
in the last 300 ms, and it is repeated ten times a second while a finger
rests. The newest message counts, so a lost one needs no answer, and a finger
that is no longer named ends without a tap. The host gives Windows all fingers
in one synthetic touch frame, moves first, then lifts, then new ones, and
names resting fingers again itself, because Windows drops a contact it hears
nothing of.

Windows takes every end of a finger that comes in a frame for a lift, and so
for a tap: one marked as cancelled, and one it dropped, too. Only when the
synthetic device goes away do its fingers end without one. So after half a
second of silence, at the end of a session, when the picture changes its size
and when the iPad cancels a finger, the host gives the device back, which ends
every finger, and makes a new one for the next touch (2 to 3 ms).

The host tells the iPad in `more`, a second set of capability bits at the end
of HELLO_ACK, HEARTBEAT and the v3 accept, that it takes fingers. Older apps
skip bytes they don't know. Without the bit, the iPad stays with the mouse.

## Versioning & release

- One version, single-sourced from `host/Cargo.toml` (`env!` into the
  banner and the mDNS TXT), matched by the iOS `MARKETING_VERSION`.
- CI builds releases from a `v*` tag: pinned FFmpeg, and the bundled driver
  pinned by tag AND by the asset's SHA-256 with a hard fail on mismatch.
  (Upstream ships the setup wrapper unsigned — the driver files inside are
  the signed part — so exact-bytes pinning is the supply-chain gate, and
  the workflow reports the Authenticode status informationally in case
  upstream starts signing.) The installer's SHA-256 is published in the
  release body, where the website reads it.

## v0.3.0 decisions

### Keep v2 and negotiate additions

The existing prefix, session-id gate, nonce replay and codec behavior stay intact.
NACK, audio, keyboard and pairing additions use capability bits and append-only
control tails. Old parsers can ignore optional tails; matching release builds are
still the supported combination. v0.1 used a different protocol and cannot stream
with v2.

### Repair missing fragments before requesting an IDR

A bounded NACK history repairs the specific lost fragments within a short delay.
This avoids multiplying WiFi fragment loss into keyframe storms. FEC remains
reserved: it would spend bandwidth on clean links and needs separate device
measurements. Keyframe recovery remains available when repair expires.

### Let the repair window follow real WiFi timing

The first repair window held at most three frames for 8–25 ms and asked for a
frame's missing fragments once, retrying once. A physical iPad on the LAN, with
the PC wired, showed why that failed on real WiFi even without injected loss.
Fragments arrived a few milliseconds out of order, so most repairs were filled
by the late original. Stalls released several frames at once, and the
three-frame bound evicted frames milliseconds before their last fragment. A
second loss in the same frame waited for the retry. A packet capture on the PC
showed the iPad's repair requests sometimes arriving about 100 ms late, while
the host answered each within 0.1 ms.

The iPad now holds up to eight frames, requests each missing fragment as soon as
it is seen, and pauses the 25 ms deadline while media or repairs stop flowing,
by at most 100 ms per frame. The host resends a fragment again after 5 ms rather
than 20 ms, so a retry can replace a lost resend. On the physical iPad over WiFi
with 3% injected loss and 1% reordering, keyframe requests fell from 5–22 to 0–1
per 20 s; the clean and 40 Mbps burst rows had no drops. A frame that is truly
lost waits up to 100 ms longer before its keyframe request when nothing else is
flowing. Marking the socket as interactive voice did not change the request
delay, so the default service class stays.

WiFi also delivered some one-datagram frames after their successor. Handing the
successor to the decoder first made the HEVC decoder reject the late frame and
every frame that referred to it. The same bitstream decoded cleanly on the iPad
offline and over USB. A complete frame that skips a sequence number now waits up
to half a frame period for the missing one; keyframes do not wait. When a stall
expires several frames together, the iPad sends one keyframe request per 500 ms,
the host's own grant interval, instead of one per frame. With both changes the
3% loss row passed three runs in a row with at most one drop and one keyframe
request each.

A frame with more than 64 missing fragments used to request a keyframe at once,
because one NACK names at most 64. At 40 Mbps a 3440×1440 frame is 72
fragments, so over Tailscale a short stall made that rule fire, and 13 of 15
such frames then completed from late or repaired fragments. The iPad now
requests a wide gap in several NACKs and asks for a keyframe only when a frame
is dropped. Evidence: `EternalMonitor-Handoff/evidence/rc-hardware-20260924/`.

### Repair a keyframe until it completes

On WiFi with 4-22% loss, iPads held a frozen picture for 1-4 s and then
reconnected. The PC answered every keyframe request at once, but each
replacement keyframe arrived incomplete. A keyframe at 1080p is 80-300
fragments, so at 10% loss one round of requests and repairs leaves some
missing. The iPad asked again once, and dropped the keyframe at its 25 ms
deadline because the small frames sent after it were already complete. Those
frames need the keyframe, so the decoder held the picture and asked for
another, which failed the same way.

A keyframe now keeps its place while the frames after it complete. At its
deadline it is held, like a frame with nothing behind it, until it completes,
a newer keyframe completes, a second has passed, or the 32 frames the
assembler holds are full. The hold only moves its deadline. The keyframe's
requests follow one schedule: after its first retry it asks again every RTT +
5 ms, sooner than which no repair can return, and only once something has
arrived since its last request. The repair simulation
(`proto/tests/wifi_repair_sim.rs`, 10% loss each way, 150-fragment keyframes
at 60 fps) completed 148 of 390 keyframes before, with 35 freezes over a
second and the longest 3.4 s. After, it completes 394 of 399, the longest
freeze is 0.61 s, and no freeze lasts a second. The 1% loss rows also lost
fewer frames.

Delta frames keep the 25 ms rule and their single retry. Holding them too,
for at most 100 ms, with every frame asking again, removed nearly every
remaining drop in the simulation, but raised the p50 latency at 10% loss from
6.6 to 10.7 ms. It would also undo the repair-window rules above, which were
tuned on a physical iPad, so it waits for a device run.

### Answer a loss after a recovery at once

With keyframes repaired, the first run on real encoders under loss (NVENC and
AMF, headless hosts with synthetic capture and the fake iPad, 1-10% loss and
300 ms outages) put the longest recoveries somewhere else. The PC's IDR began
to arrive 15-130 ms after a request (medians), AMF's reopen included. But at
10% loss the next frame was often lost within half a second of a recovery
landing. The iPad sends one keyframe request per 500 ms and the PC grants one
per 500 ms, so that loss waited for the decoder's next try 600 ms later. Most
recoveries over half a second began that way. Keyframe size was not the cause:
a P-frame was 20-30 KB, an IDR 30-100 KB, sent within one frame interval.

A loss after a recovery now gets its own IDR at once. When a keyframe has
arrived since the iPad's last request, its next GapLoss request goes inside
the 500 ms spacing, once per keyframe, without moving that spacing. The PC
grants it inside its own window when the frame the request names is at or
past the first keyframe the PC sent since its last grant, because then the
iPad already had that recovery. That grant doesn't move the window either. A
request that names an older frame, or none, as the decoder's requests do,
waits as before, so one loss still gets one IDR. A PC that does this sets
`HOSTCAP_KEYFRAME_PER_LOSS`, and the iPad asks early only such a PC. An older
PC moves its window for any grant, so an early request it granted could push
the iPad's next one out of its window.

AMF still reopens for each forced keyframe, at most once per 500 ms, so on
AMF the IDR for such a loss can still wait for that limit. The 300 ms outage
rows, which end with one request after the outage, are unchanged.

### Use Apple's usbmuxd tunnel for USB

Apple's installed device service handles the cable/trust relationship. EMLINK
wraps existing v2 datagrams, so the session, pairing, media and input machinery
stay shared with UDP. The iPad listener is loopback-only. Host frame queues are
bounded and drop whole access units with an IDR request. On 2026-09-23, the
reference PC streamed a moving 2732×2048 extended desktop to the physical iPad
for 642.9 seconds at 57.2 decoded FPS with zero drops. Rear USB-C with a C-to-C
data cable also charged the battery during that run. Timed cable takeover,
fallback and first-install trust still require their own device checks.

### Use libopus on simulator and device

The AudioToolbox experiment created a converter but produced 840 frames for the
first 960-frame packet and no useful concealment from a missing packet. The
source-built, pinned libopus package gives one tested 960-frame/PLC path. The
FFmpeg low-delay encoder uses CELT, which has no SILK in-band FEC; unavailable DTX
options are not reported as active. Compact reset silence packets cover quiet
periods. See `docs/audio-codec.md` for the probes, pins and license notices.

### Pairing controls access

A CSPRNG host token, rotating six-digit code, IP cooldown and Keychain persistence
prevent an unauthenticated LAN peer from casually taking control. USB trusts
physical access. This model does not hide the code, token or stream from a network
observer. Between versions 0.4 and newer the connection is encrypted with a key of
the device's own. With an older version on either side it is only for trusted local
networks.

### Keep Network.framework as the default UDP backend

The bounded BSD receive path remains selectable for device comparisons. Local
1440p/40 Mbps burst runs reached about 60 fps with zero drops on both paths, so
there was no measured gain to justify changing the existing default. Software
simulator results do not settle device behavior.

### Give ordinary users permission to run the VDD tasks

The installer owns privileged driver setup. A normal host launch needs read and
execute access to the SYSTEM enable/disable tasks, not a UAC prompt for every
connection. Their ACL grants that access to BUILTIN\Users; the host reports the
actual scheduler error. The 2026-09-23 campaign verified these tasks from a
Limited user token, including attach, disconnect and host-exit cleanup. The
installed host also attaches the physical iPad's extended display without
elevating the host. The final campaign on main remains required.

### Keep YUV420P after the native input-format comparison

Keep YUV420P as the default. On the reference Windows PC on 2026-09-23,
NVIDIA H.264 accepted BGRA for 601.347 seconds at 58.27 decoded fps.
The four quadrant mean channel errors against YUV420P were 0, 0, 0.33,
and 1 out of 255, below the 12/255 limit.

The pinned FFmpeg SDK's AMD H.264 encoder did not advertise BGRA or BGR0
input. The explicit BGRA run therefore fell back to libx264 and failed the
AMD hardware assertion. Its ten minutes of software streaming do not count
as an AMD BGRA pass. AMD YUV420P passed at 58.50 decoded fps with no dropped
frames, and the SDK decoded the captured 120-packet stream without errors.
Auto and BGRA remain opt-in because the required native BGRA gate did not
pass on both GPUs. Private campaign evidence is in
`EternalMonitor-Handoff/evidence/windows-colors-a0823cc/`.

### Open NVENC on Direct3D 11, with one input picture and few references

FFmpeg's NVENC wrapper makes a CUDA context for a session that comes without a
device. At 2732x2048 such a session took 534 MB of dedicated and 229 MB of
shared graphics memory on an RTX 5080 (H.264, driver of December 2026), more
than the rest of the app together. The same session on a Direct3D 11 device
took 310 + 146 MB, with one input picture instead of FFmpeg's four 246 + 56 MB,
and with three reference pictures 123 + 56 MB. Pictures still come from ordinary
memory, so nothing changes for a PC whose screen is on another card.

One input picture is enough because each picture is out before the next goes in
(`delay` 0, no B-frames). Left alone the driver keeps as many references as the
level allows, and uses at most three: H.264 comes out byte for byte the same
with three, and needs about a tenth more for scrolling text with one (104 MB)
or two (114 MB). HEVC is the same with one (97 MB). Recovery after a loss asks
for an IDR, which needs none.

A card or driver that does not take this goes back to CUDA by itself, until
Restart: when the session does not open, when an open one fails, and while a
call to one hangs (`encoder/nvenc.rs`). `ETERNAL_FAULT_DIRECT3D=open`, or a
number of pictures, tries that out.

Keeping the pictures on the graphics card from capture to NVENC would save the
copy through ordinary memory, not much graphics memory. It is a separate,
larger change: capture and encoder would share a device, and the pictures of
a PC with two cards would still need today's way.

### Give NVIDIA's encoders BGRA by default

NVIDIA's encoders take BGRA under Encoder input's new Automatic. With
YUV420P input, the Windows host copied every captured frame and converted it
with single-threaded swscale before NVENC. At an iPad Pro 12.9-inch's
2732x2048 Second screen that took about 10 ms of each 16.7 ms frame on the
development Mac, and about 9% of captured frames never reached the encoder
on the reference PC. With BGRA, NVENC converts on the graphics card. NVIDIA
BGRA already passed the 2026-09-23 comparison above. AMD, Quick Sync and x264
keep YUV420P (NV12 on Quick Sync), because AMD's encoder takes no BGRA in the
pinned SDK. A BGRA open that fails opens YUV420P at once. YUV420, Auto and
BGRA stay available, and a picked one wins.

Automatic applies to fresh settings and to a pick. It is saved as `yuv420` with
`encoder_input_automatic`. After a downgrade, 0.3.2 and 0.3.3 ignore the mark
and stream their default YUV420, instead of resetting every setting or reading
Auto, which gives BGRA to any encoder that advertises it, Quick Sync HEVC
included, with no fallback. Their save drops the mark, so the PC stays on YUV420
after the next upgrade. A picked Auto is saved as plain `auto`.

Every version before 0.3.4 saved yuv420 whether or not anyone picked it. At
first an update kept it, because a saved yuv420 can't tell a default from a
choice made to fix wrong colours. That left the slow way to everyone who had
updated: at a second screen of 2670x1878 and 120 pictures a second, a fast PC
took about 7 ms to convert and encode each one, of the 8.3 ms it has, and
pictures were lost whenever a window moved. Since 0.4 such a yuv420 becomes
Automatic once, at the first start (`SettingsFile::leave_old_input`). AMD, Quick
Sync and x264 get the same input as before either way, and BGRA still goes back
to YUV420 where it doesn't open.

- Only a PC that had a version before 0.3.4 is changed: its settings folder was
  made before 0.3.4 came out. On a newer one Automatic was the start, so YUV420
  was picked, and stays.
- On an older PC, YUV420 picked in 0.3.4 or later looks the same in the file as
  one nobody touched. It changes too, and stays once it is picked again.
- `encoder-input.txt` beside the settings says that it was done. A mark in
  `settings.json` would be lost with the first save after a downgrade, and the
  change would come again.

### Gate streaming FPS on reference hardware, not hosted VMs

GitHub's free three-vCPU macOS VM cannot run the software x264/x265 encoder and
the simulator's software decoder at 55 FPS together. In retained runs the host
itself encoded 33-52 FPS there while the app decoded every frame it received,
and only about one hosted streaming job in six passed. Hosted CI therefore
records simulator FPS but still fails on missing frames, drops, repairs, pixels,
resolution, link and audio checks. The 55 FPS gate is enforced by the full local
matrix and the 30-minute soak on the Apple silicon development Mac, and each
phase PR records those results.

### Archive without credentials, upload only with signing configured

The TestFlight job always compiles an unsigned Release archive for PRs and missing
secrets. Signed runs use a team API key and an optional temporary distribution
keychain. Build numbers increase with workflow runs; tags must match the marketing
version. External-group setup, Beta App Review and the public link remain manual
App Store Connect steps. A dry archive is not an installable TestFlight build.

## v0.3.4 decisions

### Hold a silent client's session, and say goodbye when the host ends it

A Wi-Fi uplink can stall for seconds while the downlink still works: the iPad
keeps decoding, but the PC hears nothing from it. Ending the session 3 s into
such a silence cut the picture of an iPad that was fine, and because the host
said nothing, the iPad only reconnected once its own check gave up, about 8 s
later.

After 3 s of silence (`LIVENESS_TIMEOUT`), a client that had a picture now
keeps its session and its stream: video, audio and heartbeats go on. Its held
keys, mouse buttons and pen are released then, and another iPad may take the
slot, as when the session ended. Anything from the client before 10 s
(`HOLD_LIMIT`) carries the session on, with one IDR under the usual keyframe
limit. At 10 s, or when another iPad takes the slot, the session ends with
`end=liveness` and the host sends `BYE(error)`. Late packets of that session get
it again, at most once a second for a minute. Every 0.3.x iPad reconnects at
once on `error`, and ignores a BYE for a session id that isn't its own.

- HELLO_ACK still advertises 3000 ms. Every iPad's own check of the PC runs on
  it, so a larger value would slow down noticing a PC that is really gone.
- A client that never counted a frame still ends at 3 s, so startup failures
  keep their `no_video` diagnostics.
- The second screen counts a held session as gone, so the virtual display still
  goes 13 s after the iPad's last packet.
- The stream goes on during the hold rather than pausing, because a pause would
  freeze an iPad whose downlink is fine. For an iPad that is really gone, that
  costs up to 7 s of video sent to nowhere.
- Input that waited in a stalled uplink is dropped rather than landing seconds
  late, perhaps in another window. Every 0.3.x iPad stamps input and pings with
  one monotonic clock (`client_time_us`, `t1_us`). The session keeps the
  smallest difference between host time and that stamp: the clocks' offset plus
  the quickest trip, allowed to rise 1 ms a second so a slow iPad clock never
  looks late. Input over 1 s (`INPUT_LATE`) past it is late. The relay drops it,
  except a release of a key, button or Pencil contact the PC still holds, which
  lands where the PC last saw it. A dropped press also drops its release, and a
  Pencil stroke whose start was dropped is dropped to its end. Unstamped input
  is never late.
- Logs: `Client silent — holding the session` (WARN), `Client heard again —
  session kept` (INFO, with `silent_ms`, `held_ms` and `heard`), and `Dropped
  input that arrived late` (INFO, `late_input` and `max_late_ms`, a second after
  a burst of late input ends). The expiry WARN adds `silent_ms`, `held_ms`,
  `last_heard` and the session's `late_input`. The `session_summary` line is
  unchanged.
- With auto-reconnect off, an iPad whose session ends this way says the PC
  ended the session, and its own summary says `end=goodbye`.

Rejected: a longer liveness timeout, because held input and the device slot
would wait for it too, and pausing the stream during the hold.

## Browser viewer decisions

### `str0m` for WebRTC, `hyper` for the page

The host needs one direction of video and audio and two data channels.
`str0m` is a plain value: no tasks, sockets or clock of its own. One task owns one
browser, dropping it frees everything, and time comes from outside, as in the
rest of the transport. It also packetizes H.264, answers NACKs and sends the
playout delay hint, which the first version did by hand.

Compared in December 2026, by crates added to `Cargo.lock` and by the size of a
release binary that only answers an offer (0.6 MB without WebRTC):

| | Crates | Size | |
| --- | --- | --- | --- |
| `webrtc` 0.17.4 and `axum` | 148 | 9.1 MB | The previous API, kept for fixes; tasks and callbacks |
| `webrtc` 0.21.4 and `hyper` | 87 | not measured | A new API since 0.20 |
| `str0m` 0.26 and `hyper` | 64 | 5.4 MB | Monthly releases |

All are MIT or Apache-2.0. `str0m` uses `aws-lc-rs` on every platform, so the tests
on a Mac run the cryptography Windows does. `hyper` alone serves the page: six
files and one request need no framework, and its connection builder has the time
limits.

Rejected: staying on `webrtc`, where 0.21 would be as much of a rewrite.

### A link in the process, not a loopback socket

A browser's bridge could speak the UDP protocol to the host over 127.0.0.1. It
would then look like an iPad at a local address, share the UDP path's pacing
and jitter rules without a network behind it, and cut each picture up only to
put it together again. `LinkId::Browser` is a third kind of link beside UDP and USB.
The transport loop has one place that knows it: it hands the picture over whole.

### Reports from the browser's own statistics

RTCP receiver reports count a lost packet whether or not a repair brought it, and
the library does not say when one came that shows nothing new. The page reads the
browser's statistics instead, twice a second: packets received, lost and repaired.
So the host learns of a stall, credits a repair only when the browser has it, and
can tell where a new stream begins. A browser that does not count repairs gets no
credit for them.

## v0.4 decisions: the Mac host

### Promise only what works

The host names what it can do in the HELLO_ACK (`host_caps`). On a Mac those
things come and go: Accessibility is needed for touch, Pencil and keyboard,
Screen Recording for the picture and the sound. So a Mac names
only what works at that moment, and an iPad that sets `FEATURE_LIVE_HOST_CAPS`
also gets the current set in every heartbeat, so its controls appear and go away
during a session. An older iPad reads them when it connects, and learns of a
change at its next connection. `HOSTCAP_MAC` lets the iPad name the keys as a Mac
does and send Command as Command.

Without Screen Recording the host streams a still picture of one sentence that
says what to do. It is ordinary video, so every iPad version shows it, and nobody
sees the test picture. A heartbeat notice carries the same fact for VoiceOver.

A locked Mac is not a lost ability: it keeps its controls, says it is locked, and
macOS decides what input the lock screen takes, which is none from here.

### Another process silences the computer

While its sound plays on the device, a Mac is silent. A Core Audio process tap
could do that, and ends with the app, but needs a second permission, and without
it delivers silence rather than an error. Muting the output needs none, and
ScreenCaptureKit takes the sound before the output's volume. A mute outlives the
app that set it, though. So a second copy of the program sets it, and takes it back
when its standard input ends: when the device leaves, the app quits, or the app
crashes. It leaves alone what the user muted before or turned up since, and follows
the sound to another output.

On Windows the same helper mutes the output and never touches its volume. Windows
keeps a mute over a restart, so the helper notes on the disk what it is about to
take, and mutes nothing that it can't note. It starts apart from the app, since
ending a program can end the ones it started, and it answers before Windows signs
out. If it is ended all the same, the note gives the sound back: at once while the
app runs, otherwise when the app or Windows starts next (`RunOnce`), and the
uninstaller does it too. Windows may write an unmute to the disk only later, so
the note stays two minutes longer than the mute. Headphones that left while muted
are awaited for a month.

What Windows can't tell at the moment, such as while its sound service starts, is
no answer: the mute stays noted and is taken back once it can be read.

Windows has one mute per output for all its users. So the PC plays while another
user sits at it, though the first one's programs run on.

One case stays: the app and the helper are both killed, and nobody signs in or
starts the app again. The PC is then muted until someone unmutes it, as its own
volume icon shows. The same holds for headphones that are unplugged while muted
when the program is uninstalled.

Whether a muted output still gives loopback its sound depends on the output:
[mute applies to the stream](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/ksproperty-audioloopback)
on some and not on others. So the host listens after muting. If a program plays, as
its session's own meter says, and nothing arrives for half a second, it listens to
the programs instead of the output (process loopback, Windows 10 2004 and later).
If nothing arrives that way either, it takes the mute back and the PC plays along:
sound on both is better than on neither. It remembers this for the output until the
app closes, says so once in the log, and tries again when the user switches from
both to the device alone.

### Our own VideoToolbox session, not FFmpeg's

Measured in October 2026 on an M1 Max with macOS 15.7, at 2670x1878:

| | FFmpeg | Own `VTCompressionSession` |
| --- | --- | --- |
| Frames held in the encoder | 4-15 | 2-5 |
| Encode latency, HEVC at 60 fps (median) | 134 ms | 35-40 ms |
| HEVC level at 120 fps | 5.1, one too low | 5.2, legal |
| Changing the bitrate | reopen: 60-150 ms without packets | one property, under 1 ms, no gap |
| ScreenCaptureKit's surfaces | copied | taken as they are |

Low-latency rate control stays off: at this size it drops every frame that
arrives while it is busy. `RealTime=false` through FFmpeg stalled for up to 33 s
under load. H.264 stops at 60 fps, since full size at 120 has no legal level
below 6.0 and the hardware reaches about 85.

### What CGEvent needs

Read back field by field from built events, without posting any:

- A tablet event's subtype is set before its other fields. Set later, it wipes
  them; without it they are not stored.
- Device IDs are 16-bit. Mouse pressure is 8-bit and tablet pressure about
  16-bit, so both are set: some apps read one, some the other.
- Tilt runs from -1 to 1 for 60 degrees either way.
- Modifiers and Caps Lock are "flags changed" events, not key down and up, and
  events from a private source carry no flags unless the host sets them. That
  goes for the pointer's events too: an app reads Cmd-click, Shift-drag and
  Control-scroll from the click, the drag and the scroll themselves.
- Text comes one UTF-16 unit at a time. The first half of a pair waits for the
  second, and both go out as one event.
- Key codes name positions, not letters, as USB's do. A hardware keyboard types
  its own labels when the Mac uses the same layout.
- A shortcut from the on-screen keyboard is sent as the key's US position too. For
  a Mac the iPad marks it, and the host looks for the key that types the character
  on the layout in use: first with Command, where Russian, Greek or Arabic layouts
  type Latin letters, then without. A digit or sign gets the Shift that layout
  needs. If no key types it, the US position stands, unless a sign would
  become a letter's shortcut there: then nothing is pressed. Windows only knows
  the position.
- macOS wants its input source calls on the main thread. The main thread reads the
  layout at start and when macOS says it changed; the input thread uses the last
  one read. A key goes up as the one that went down, whatever the layout is then.

### The second screen's three sizes on a Mac

A second screen has the same three sizes as on a PC, More room, Normal and Bigger
text. An iPad starts at Normal, an iPhone Duo at Bigger: at Normal the menu bar and
the pointer are hard to see on its small screen. The display is made with all three as modes, so a new
size doesn't take the display away and the windows stay where they are. macOS
draws Normal and Bigger text at two pixels a point and the picture is scaled to
the device's own pixels, so text stays sharp.

macOS doesn't always start a display in the mode wanted, and may pick one without
Retina. So the app sets the size itself and checks that macOS took it. If it
didn't, the display is replaced once by one with only that size. A size picked in
System Settings is kept for that device, like the side.

macOS 26 reportedly can't remove a display whose mode was changed, until the
process that made it exits. This still needs a check on a real macOS 26; if a
display stays behind there, a small helper process that owns them is the way out.

### What the second screen leaves behind

Nothing of its arrangement is saved. The app remembers which side of the Mac each
device stands on (`ipad-sides.json`) and puts the new display there each time, for
the login session, never permanently. It moves only that display, except where it
stood between two of the Mac's own screens: those close the gap. macOS keeps one
arrangement for each set of screens, so the one with only the Mac's own screens
isn't touched and is back as soon as the second screen is gone. When macOS moves
the display while the screens settle, the side is asked for again a few times, for
about 12 seconds. Once it has stood there, a move is the user's, made in System
Settings, and is kept.

### Trying again, and when to stop

A second screen that macOS doesn't make, or takes away again, is tried four times
with growing pauses (2, 5 and 15 s), because each try makes every screen blink.
The device mirrors the main screen meanwhile. Then the window says so and offers
Try again. A display that stood for a minute counts as good and starts the count
anew, and so does another device, or one that comes back after a minute or more. A
connection that only breaks off for a moment doesn't. Whatever happens, eight
failures in an hour are the end until the user clicks Try again, or turns the second
screen or streaming off and on.

A stream that keeps failing is restarted six times in a minute at most, as on
Windows. There it then ends until someone clicks Start. A Mac's video encoder can be
stuck for a minute and come back by itself, so on a Mac with a device connected the
tries go on, one a minute, and the window says so. The device is told that the Mac
restarts, and connects again. A minute of running well ends this.

A pause that macOS makes in capture (locked, asleep, another user) is waited out.
Stop Sharing in macOS' own menu is the user's wish: streaming stops, and only
Start brings it back.

With no device connected nothing is captured, so macOS shows no recording sign.
While one is connected the app opts out of App Nap. The display and the Mac still
go to sleep as the user set them, which is what the Windows host does.

### Every quit is the same

After Cmd+Q, Quit in the Dock, a sign-out and a shutdown, macOS ends the process
itself and never comes back to `main`. So on a Mac the teardown runs from
`eframe`'s `on_exit`, which all of them reach. A termination signal closes the
window first, and runs the teardown without it if it doesn't close in 5 seconds.

### The screen controls on a Mac

The iPad's panel asks the computer to change the screen, and the computer says what
is so (`SCREEN_ASK`, `SCREEN_STATE`). A Mac takes part with what it can do:

- It offers second screen and mirror, the side of the desk, and Fill in mirror.
  Its state never names the tablet, turning or text size, so the panel doesn't show
  them. The panel leaves sound out while the capabilities don't name it: a Mac's
  sound comes with the same permission as its picture.
- Every wish goes the same way as this window's own buttons: the mode and Fill as on
  the home page, the side through `capture::put_device`, and asking for the second
  screen again after macOS refused it through `capture::try_second_screen_again`. A
  restart alone would leave the count of failed tries as it is.
- The second screen is not "on its way" while the Mac is locked or its display is
  asleep. It only comes after that, and the heartbeat's notice already says why.
- `session_caps()` in `transport/session.rs` makes the capabilities for the HELLO_ACK
  and for the heartbeats that replace them. It takes `HOSTCAP_SCREEN_CONTROLS` away
  for a device that can't ask, so no heartbeat offers it the panel.
- The iPad follows the capabilities for as long as the session lasts. The panel's
  words come from `ScreenControls.isMac`, which stays between two sessions.

### No "Fix it" on a Mac

Its repairs are for Windows: the firewall, the cable, the display driver, the
graphics card, and settings of the encoders there. A Mac's window therefore shows
none of its buttons. What a Mac needs has a notice with its own button: a permission,
"Try again" for the second screen, or "Reopen EternalMonitor".

## v0.4 decisions: Windows

### Text sizes at the iPad's own pixels

The second screen's three text sizes used to be three sizes of the display, two of
which the iPad enlarged. Text looked soft at Normal, where new iPads start. Now the
display has the iPad's own pixels at all three, and Windows draws text at 100, 150
or 200 %, as on any monitor. The Duo's outer screen has 100, 125 and 150 %.

- Windows' settings page sets the scale of one display with two calls Microsoft
  doesn't document. `display_scale` uses the same two. No answer for half a second, or a
  scale that isn't there half a second later, gives the smaller sizes back for that iPad.
  The next connection tries once more, then only picking a text size does, until the app
  starts anew. On a locked PC Windows can refuse anything, so there it is tried again
  once the PC is unlocked, up to three times. Where Windows answers and has fewer than
  three scales, the smaller sizes stay until the app starts anew.
- Windows keeps the scale for the display, not for the iPad: every iPad looks like the
  same monitor to it. So the app sets it each time it sets the mode, and puts back
  what it found before it turns the display off, for an iPad that needs no scale, and
  when it quits. If the app is ended by force, Windows keeps the last one until then.
- The scale of the PC's own monitors is never set: `set_step` checks that the display
  is the virtual one, and that no other shows the same picture ("Duplicate these
  displays"), which would get the scale too.
- What someone sets in Windows' display settings stays. The app sees it within two
  seconds, keeps it for that iPad, and highlights the text size it is nearest to, More
  room for anything below Normal. A click on that one sets exactly it, in the window and
  on the iPad. A size picked under Advanced or tried by "Fix it" means those pixels, and
  Windows' scale is left alone.
- After an update an iPad keeps what was chosen: Normal and Bigger get sharp, and one
  at its own size keeps its size and its scale. `vdd-resolutions.json` still holds the
  size an earlier version sets for the same choice. Bigger on the Duo's outer screen was
  twice its own pixels, more than the 150 % it has now: who chose it before keeps 200 %.
- More pixels take more work. With only the processor to encode, the smaller sizes
  stay. A graphics card that sends less than 90 % of the pictures for three seconds of
  movement, three times within ten minutes and at least a minute apart, gets them back
  too: a game, a battery or a PC that just woke up holds a fast one back for a while. The
  first five seconds after a change of the resolution, the encoder or the capture don't
  count, nor does a time when the encoder waits for the connection.
- The smaller size stays for ten minutes, twice as long each further time. Then the
  iPad's own pixels are tried again, but only while nothing on the screen has changed
  and nobody has touched the iPad for three seconds, so nobody sees the change. The next
  connection tries them at once, as does someone who picks a text size. After a time as
  too slow, one slow stretch is enough, until the PC has kept up with three minutes of
  movement.
- That took up to four minutes on a PC that needed 6.8 of its 8.3 ms to convert and
  encode a picture at 120 a second, and began anew with each connection. So the time a
  picture takes is measured too. If it is more than 70 % of what there is, even in the
  best second so far, no game is to blame: the three slow stretches may follow each
  other at once, nine seconds of movement, and the next connection and another text size
  start with the smaller size. A card that was faster before the game started has the
  minutes from above. The way back is the same quiet moment after ten minutes, another
  encoder or frame rate, or Restart, which a changed setting needs anyway. It is not
  saved: a new version or another graphics card starts the app anew.
- Half the pictures at full size would keep the text sharp too. But 60 is the default,
  so 120 is there only where someone chose it, and with Smoother the first bad moment
  already rests at 60 on AMD and Intel. So the size gives way, as before.
- Someone who chose Smoother wants it smooth. Encoders that open again for another frame
  rate (AMD, Intel, libx265) rest at Automatic's when fewer than three quarters of the
  pictures come. At the iPad's own pixels the PC can be the reason, if the screen showed
  enough and fewer were encoded. The first time Smoother rests all the same, as one bad
  moment says little. Again within five minutes of that rest, the PC gets the smaller
  size instead. If Smoother has to rest there about as soon, it has the iPad's own pixels
  back and rests: less work didn't help. A film, and one with a resolution of its own, only makes
  it rest.
- A rest of Smoother lasts a minute, and twice as long each further time, up to ten
  minutes. After two minutes of movement at its frame rate the next rest is a short one
  again: a moment now and then is no PC that is too slow. A rest for a slow connection
  needs three such minutes. It ends only once the bitrate is back, so after two the
  picture would change up to thirty times an hour on a connection that falls every four
  minutes.
- Windows doesn't say who set a scale. The app notes the one it had and its own in
  `vdd-scale.json` before it sets it, and puts the first back only while the display
  still has exactly its own. The note stays until the display is seen with the first
  again. After an app that was ended by force, the next run does that
  once it has the display on. A scale someone sets while the app doesn't run stays.

### The cable without Apple Devices

Before 0.4 Windows reached an iPad only while Apple's app Apple Devices was open,
which few people knew. Now the PC reaches the iPad by itself
(`host/src/transport/cable/`):

- **The order.** Apple's service answers and lists the iPad: it is used, as before.
  Otherwise our own way. An iPad has 15 seconds from the moment Windows has it
  ready; the clock stands still while Windows sets it up and while the iPad is
  locked or waits for Trust. After that one window offers Apple Devices.
- **Which iPads.** One that has used our app over a cable on this PC, or any while
  someone has our window open, on whatever page, and no iPad is connected. A device
  that only shows the buttons doesn't count as one. When an iPad is connected over
  Wi-Fi and only one is on a cable, that one is tried too, and let go without a word
  if our app doesn't answer within 15 seconds, or if nobody unlocks it and taps Trust
  within a minute. Every other iPad stays as Windows has it. The known ones are kept
  in `cable.json` beside the settings, not by their serial numbers but by what those
  become with a secret of this PC. "Forget all iPads" deletes that file, and lasts
  until an iPad connects over a cable the next time.
- **Which iPhones.** They run the app too, but many only charge at the PC. One that has
  used our app over a cable here is taken like such an iPad, and any while our window
  is open and waits for an iPhone. On a PC that has met no device yet, a single iPhone
  is tried while our window is open, and let go without a word: it may be the owner's
  first. Nothing is fetched for it and nothing of Apple's starts. While the window
  waits for an iPad, or one is connected over Wi-Fi, an unknown iPhone isn't touched,
  because our event makes it connect anew. An iPad beside an iPhone on Wi-Fi isn't
  either.
- **What it changes for others.** Windows has one event for all Apple devices.
  While we hold it, an iPhone or a second iPad that is plugged in shows its second
  interface too, and its photos are gone from Windows for 5 to 15 seconds. Letting
  go once our iPad is open doesn't help: its interface goes away within two seconds.
- **Only one side at a time.** Apple's service can't see an iPad we hold, and we
  can't reach one it holds. Someone who opens Apple Devices gets a line with a
  button that hands the iPad over. We never end another program. After the sign-in
  Apple's service gets up to 30 seconds if Windows starts it by itself, and one
  answer that fails is no reason to take an iPad from it.
- **No driver of our own.** Everything goes through what Windows brings for an iPad
  by itself. What isn't documented is in `undocumented.rs`, one sentence each, and
  when one of them fails, the window comes up. Nothing waits for a driver that
  doesn't answer: opening, closing, reading and writing have threads of their own.
- **A way out of everything that stops.** An iPad that owes an answer for three
  seconds gets one more call. The iPad answers it, not the app, so a quiet one is
  left alone: no stream, the app in the background, a still picture. One that goes on
  speaking for two seconds and answers nothing is awake and hears nothing any more:
  its interface is opened again. One that says nothing at all may only be locked, so
  its connection stays, the log says so, and our window says to unlock it. An iPad
  that doesn't come back with its second interface is tried three times. When
  Windows' driver itself hangs, the window says to unplug the cable, because Apple
  Devices can't have the iPad then either. Unplugging the cable and plugging it in
  again starts everything from the beginning. Only an iPad that is missing for a
  moment after the PC slept, and is back in the same socket within ten seconds,
  wasn't plugged in: one that somebody disconnected stays disconnected.
- **One write at a time.** The driver takes several at once, but then the iPad soon
  hears nothing more until its interface is opened again. The empty write that ends
  a full packet counts too. The stand-in in the tests refuses a second one.
- **Apple Devices from the Microsoft Store** goes through the interface of winget,
  after a click on Install beside the Store's terms. Windows reads the description
  of that interface from `Microsoft.Management.Deployment.winmd` next to the app
  (from microsoft/winget-cli, MIT; its license ships beside it).
- **A switch for everybody**: `cable_uses_apple_devices` in `docs/remote-config.md`
  turns our own way off without an update, also in an app that runs. Turning it back
  on needs a restart of the app.
- Older iPad apps say that Apple Devices is missing when a PC doesn't offer
  `HOSTCAP_USB`. A PC with its own way always offers it.

## Deferred

- Physical iPad and full reference-PC campaign results: tracked in the hardware runbook.
- FEC, zero-copy GPU capture and dirty-rectangle encoding.
- On a Mac: updates, and a Mirror choice of its own.
- A first-party signed display driver.
- Public App Store distribution; testers use TestFlight or source builds.
