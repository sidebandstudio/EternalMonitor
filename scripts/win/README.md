# Reference PC tests

These scripts use `ssh windows` from devbox1. Builds, toolchains, temporary
files, and logs stay under `D:\AgentWork`. `remote.sh sync <branch>` copies
the scripts and updates the clean PC checkout. It refuses to overwrite
uncommitted work.

For a different test PC, set both `EM_WIN_SSH` (an SSH host alias) and
`EM_WIN_ADDRESS` (the IPv4 address that the receiving app can reach). All
SSH commands and file transfers use the alias. Both `e2e_real.py` and
`soak.sh --real` validate the pair before starting a host. For example,
with a configured test alias and the corresponding LAN address, run

```sh
export EM_WIN_SSH=test-laptop EM_WIN_ADDRESS=192.0.2.8 EM_WIN_GPU=amf
scripts/win/remote.sh stream-target
python3 scripts/e2e_real.py --rows R-amf-h264 R-amf-h264-loss3 R-amf-burst R-reconnect
```

Replace that documentation address with the test PC's address. Use
`EM_WIN_ROOT`, `EM_WIN_REPO` and `EM_WIN_FFMPEG_BIN` for alternate Windows
paths. The parent of the runner root supplies the build's LLVM, cargo,
rustup and temp directories. Use `EM_SIZE` for that desktop's pixel dimensions. The default GPU
is `nvenc`. A row that explicitly names a GPU always exercises that GPU.
The normal console idle check still applies.

SSH and file copies allow ten seconds to connect and detect an unresponsive
connection with three ten-second keepalive intervals. A lost SSH connection
does not prove that its remote command stopped. Check the tracked process and
job status after reconnecting before starting another test.

```sh
scripts/win/remote.sh sync v030/p7-verification
scripts/win/remote.sh build --release
scripts/win/remote.sh firewall 'D:\AgentWork\Eternal-Monitor\target\release\eternal-host.exe'
scripts/e2e_matrix.sh --real
```

Set `EM_SIZE` to the current primary display size for both the real matrix and
`scripts/soak.sh --real 1800`. It defaults to `1920x1080`; the reference PC's
current primary display requires `EM_SIZE=3440x1440`. The VDD row uses the
simulator's advertised size instead. The input row verifies the probe bounds
against `EM_SIZE` before it starts a host that can inject input.

For a stream check on another physical display, set `EM_CAPTURE_DISPLAY` to
its exact DXGI name, such as `\\.\DISPLAY2`, and set `EM_SIZE` to that display's
pixel size. The test pattern follows the same output. This lets the 1080p
loss/burst checks run on the secondary screen without changing the primary.
Keep the input row on the primary screen where its probe is placed.

The session runner refuses an RDP or missing console session. Pattern,
probe, and host runs require two minutes idle because host startup can
change the virtual display. Screenshots can run while the console is active.
For a window the owner has explicitly made available, set `EM_PC_AVAILABLE=1`
to bypass that idle check. It does not bypass the console-session check.
Detached tasks expire after their timeout and unregister on exit. Limited
tasks receive DELETE permission for the current user on their own temporary
registration. This leaves the task definition and other permissions protected.
Run `Test-InteractiveCleanup.ps1` on the reference PC to verify that a completed
Limited task removes itself. Job output
and exit status are in `D:\AgentWork\em-v030\jobs`. Host settings are isolated
in `D:\AgentWork\em-v030\state`, and the pairing database in
`D:\AgentWork\em-v030\local-state`. Both APPDATA and LOCALAPPDATA point into
this disposable test directory before the host starts.

`remote.sh stop-host` checks the recorded PID, creation time, and executable
path, then closes the GUI or delivers Ctrl+C from the same console session.
It reports a failed graceful exit even if forced cleanup succeeds.
`stop-host --kill` is reserved for the reconnect test and failed cleanup.
`session-log 0` prints the host's session log from that state folder, and
`session-log 1` and `2` the older parts the host rotated away. `soak.sh --real`
stops the host before the simulator app, then collects all three.
`pattern stop` and `probe stop`
close the test windows using their flag files. Check task output if a window
does not appear; an SSH process cannot capture the interactive desktop.

`shot <name>` saves private desktop screenshots in the handoff evidence
folder, outside the repository. `EM_EVIDENCE_DIR` can select another private
folder. Never commit desktop screenshots or input-probe logs.

The real matrix runs thirteen rows: baseline, NVENC and AMF in both codecs,
loss/repair, a fixed 40 Mbps burst, WASAPI audio, code pairing, input, VDD,
host restart and the host GUI. Run a selected row while investigating with
`python3 scripts/e2e_real.py --rows R-input`. Results, simulator screenshots,
UI result bundles, desktop screenshots and logs all go under the private
evidence folder. Remaining rows say `NOT RUN` after a failed prerequisite.

The input row launches a fullscreen animated probe, records its PID, then
sets `ETERNAL_INPUT_WINDOW_PID` on the host. This optional guard checks the
foreground process, window title and pointer bounds before every injection;
it permits only the test's pointer events, `Hi!` and Enter. The row fails if
the probe loses focus. It checks five clicks within three desktop pixels, a
held-button drag, upward two-finger scrolling, a right-click and the exact
received text. XCTest's two-touch adapter is compiled into the UI test runner
only. `probe-info` reports the process and bounds; `probe-log` retrieves the
observed Windows events. Do not run this row while using the PC.
It runs last because injected events reset the Windows input-idle clock;
wait two minutes before manually starting another display/input row.
After capture opens, `probe-arm` waits for foreground focus. If Windows denied
the activation request, the probe hit-tests its own center and makes one
activation click there. The checker separates that click from relayed test
input and rejects events sent before the probe reports `Armed`.

`gui Stream|Settings|QR <name>` uses UI Automation on the tracked host window
and saves a cropped screenshot plus its accessible labels and AutomationIds. It
finds controls by AutomationId, the English name a translated control keeps,
then by name, so it works in any window language. `vdd-state`
reports the driver state and mode XML. The VDD row verifies both client
disconnect and host exit while streaming, then verifies the display is
disabled. If the host leaves the driver on, the row fails. The runner
only asks for fallback cleanup when it can still identify the original
physical primary. `vdd-disable` checks for a live physical primary in the
console session again before calling the installed cleanup task.

The VDD row never streams or saves the PC's own screens. It uses the
`usb-direct,test-hooks` build with an in-memory identity, keyring and
pairing database. It refuses `EM_INSTALLED_HOST=1` and starts no client
until the host logs that it obeys `ETERNAL_USB_DIRECT`
and `ETERNAL_E2E_VIRTUAL_ONLY`. With that variable, a test build captures
only a screen whose one active monitor is the virtual display (`MTT1337`
hardware ID, not cloned), and sends no picture until then. The host applies
changes to refresh rates, screen positions and resolution temporarily
without saving a Windows display profile for the test. Shipped builds
ignore it. `display-state` lists the console's screens by monitor hardware
ID. The row requires the physical primary and its mode to be unchanged
while connected, and the layout to be restored afterwards. The runner
matches each decoded session to an active capture from the tracked host,
checks that capture returns to idle in between, and verifies a shutdown
of the second session in both the capture and transport logs. `stop-host --live`
fails unless it shuts down a host that is still running. `pattern stop`
waits until the pattern process exits. The row's screenshot renders only
the verified pattern window. Before saving it, the script checks the
window, its screen and the pattern. `result.json` reads FAIL until every
check and cleanup has finished.

AMF rows use `ETERNAL_AMF_DIAG=1`. `diagnostic h264|hevc <row>` validates the
first 120 captured packets using the pinned Windows FFmpeg SDK and retrieves
the bitstream. Hardware selection is asserted from the last opened encoder;
an override request or software fallback cannot pass the row.

Run the additional performance checks separately from the short matrix:

```sh
python3 scripts/e2e_real.py --rows R-yuv-nvenc R-yuv-amf R-bgra-nvenc R-bgra-amf R-fps120 R-autostart
```

Each BGRA row streams for ten minutes and checks that direct input remained
active without encoder or capture errors. Four interior RGB patches are
compared with the same encoder's passing YUV row; mean channel error must be
below 12/255 in each quadrant. Channel medians exclude the moving amber stripe.
The 120 FPS row requires an encoder negotiated at 120 and reports actual
decode throughput without requiring the simulator to reach 120 FPS.
The startup row toggles the real GUI checkbox, verifies the quoted executable
in HKCU Run, verifies removal, and restores the original registry value.

`EM_RUN_LEVEL=Limited` runs the host without elevation. After the installer
campaign installs under `D:\AgentWork\em-v030\installed`, use
`EM_INSTALLED_HOST=1` to test that exact installed executable. These variables
do not install anything or modify the user's normal settings profile.

Record current AC power timeouts before changing them and restore those same
values after the campaign. Remove temporary firewall rules with
`remote.sh firewall <path> --remove`, close test windows, stop the host, and
verify that the virtual display is disabled when finished.
