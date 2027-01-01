# Contributing to EternalMonitor

Thanks for helping. You don't need to know Rust or Git to contribute.

## Pick what you like doing

- **Report a problem.** Open an [issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose) for a bug or an idea.
- **Fix a sentence in the docs.** Click **Edit this page** on any page at [eternalmonitor.dev/docs](https://eternalmonitor.dev/docs/) to propose a change right in GitHub.
- **Translate.** Both apps and the website come in 11 languages. Open an issue or pull request to fix wording or add a language.
- **Test your devices.** Send a [compatibility report](https://github.com/sidebandstudio/EternalMonitor/issues/new?template=compatibility.yml) with your computer, iPad or iPhone and how it ran. No code needed.
- **Write code.** Pick a [good first issue](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue) for something small, or check [ROADMAP.md](ROADMAP.md) for larger work. For big changes, open an issue or ask on the [Sideband Discord](https://discord.gg/Xc7NykBZ6z) first so we agree on the approach.

## Find a place to start

| What you can offer | Where to look |
| --- | --- |
| A few minutes in a browser | [No code needed](https://github.com/sidebandstudio/EternalMonitor/labels/no%20code%20needed) |
| A language you speak | [Translation and wording](https://github.com/sidebandstudio/EternalMonitor/labels/area%3A%20localization) |
| A device or a simulator | [Needs testing](https://github.com/sidebandstudio/EternalMonitor/labels/needs%20testing) |
| Your first code change | [Good first issues](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue) |

You can also browse [Windows](https://github.com/sidebandstudio/EternalMonitor/labels/platform%3A%20Windows), [Mac](https://github.com/sidebandstudio/EternalMonitor/labels/platform%3A%20macOS), [iPhone and iPad](https://github.com/sidebandstudio/EternalMonitor/labels/platform%3A%20iOS) or [Linux](https://github.com/sidebandstudio/EternalMonitor/labels/platform%3A%20Linux).

Read the latest comments and check for a linked pull request before starting. If someone
is already working on it, a second test is welcome. For **needs testing**, check which
build the author asked for. A change in a pull request may still be missing from Stable
or from `main`.

Stuck? Leave a comment with the step that blocked you. **needs info** means we're
waiting for details about a report. **needs maintainer** means the next step is ours.
You don't need permission to propose a small change or access to edit labels.

## Set up

You don't need write access to this repository. [Fork EternalMonitor](https://github.com/sidebandstudio/EternalMonitor/fork), clone your fork and create a topic branch from `main`.

Set up your build with one command:

```bash
scripts/setup.sh    # Mac or Linux
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1    # Windows
```

Full steps for Windows, macOS and the iPad app live in [Build from source](https://eternalmonitor.dev/docs/build/). You can do most work on a Mac using the synthetic capture source and the iPad simulator. Windows-only paths (DXGI capture, GPU encoders, input injection and the virtual display) need a Windows PC to test for real.

## Test with EM Dev

EM Dev is the blue app with **dev** under the bars. Use it when testing a change you built.
It runs optimized code, keeps its own settings and pairings, and skips public update checks
and automatic diagnostic uploads. Stable stays installed. **Quit the other desktop host first**,
including its tray icon. Both use the same network port and Windows display driver.

From the root of your checkout, after setup, pick the side you want to test.

**Windows host** (PowerShell)

```powershell
cargo run --locked -p eternal-host --profile developer --features developer
```

This builds into `target/developer`. Rebuild with the same command after you pull changes.
Settings and logs live under `%APPDATA%\EternalMonitor Dev`. Local credentials live
under `%LOCALAPPDATA%\EternalMonitor Dev`. The build doesn't install a display driver.

**Mac test host**

```bash
scripts/dev-host.sh
```

This launches a test pattern and synthetic audio. You can pair and stream without sharing
your desktop or signing a Mac app. It uses the test suite's in-memory keyring and a fresh
temporary folder. Pair again after each restart. Test Mac permissions, capture and input
with the [signed Mac app](packaging/macos/README.md).

**iPhone or iPad** (Mac with Xcode, XcodeGen and an iOS 17 or later simulator)

```bash
scripts/dev-ios.sh
```

The default simulator is iPad Pro 11-inch (M4). To choose another, run
`EM_SIM_NAME="iPhone 16 Pro" scripts/dev-ios.sh` or set `EM_SIM_UDID`.
Use `scripts/dev-ios.sh --build-only` to verify the app without booting a simulator.
For hardware, run `xcodegen generate --spec ios/developer.yml`, open
`ios/EternalMonitorDev.xcodeproj`, choose your signing team for the app and run the
EternalMonitor scheme. The Dev project runs Release by default. Use the regular
project and release scripts for distribution.

### Optional Windows hardware dashboard

To try the dashboard, add the feature flag to the Windows build.

```powershell
cargo run --locked -p eternal-host --profile developer --features developer,hardware-dashboard
```

After setup, turn on **Hardware dashboard** on Home. You can also wait for
the one-time invitation. It appears while an iPhone or iPad is connected,
once Home is visible and the other setup questions are out of the way.
Closing the app with the invitation open counts as dismissing it. Opening
the dashboard starts sampling. Closing it or turning it off stops sampling.

Drag the window to an extended display or choose **Show as overlay**.
Open the gear in the overlay, or choose **Overlay** in the dashboard options,
to preview your changes. Choose **Balanced**, **Gaming**, **Streaming** or
**Cooling** to prioritize different readings from the sources you enabled.
Each preset remembers its own readings, order, layout, graphs, colors and
limits. Switch presets at any time. **Reset this preset** clears just those
choices for the current preset. The sources, refresh rate, chart period,
placement, scale, opacity and lock stay the same.

- Use the arrows and the plus and minus buttons to build your own list.
  **Choose for me** restores automatic selection. The window has its own list.
- Choose compact rows or tiles, the number of columns, the value color and
  whether to draw graphs. The layout uses fewer columns in narrow windows.
  Scale and opacity apply to the overlay. Sampling and history length apply to both views.
- **Temperature unit** follows the source by default. Choose °C or °F for both
  views. Existing limits keep the same temperature when you switch units.
- Use the pencil beside a reading to set a short name, color, graph and
  number of decimal places.
  **Value shown** can display the latest sample or the minimum, average or
  maximum over the chart period. The average counts each available sample
  once. The chart still shows individual samples. A missing sensor shows a dash.
- **Highlight** compares the selected statistic before rounding to a limit you choose. A red
  value and an exclamation mark flag readings outside the limit. If the sensor
  itself changes units, set the limit again in the new unit.
- Choose a corner under **Placement**, or drag the top bar to use a custom
  position. The overlay remembers its display and position. If a display is
  gone, the overlay comes back on an available one. Swipe or scroll for more.
  A locked overlay passes clicks through. Use **Unlock overlay** or
  **Restore dashboard window** on Home to get the controls back.

Windows provides CPU load, memory use as a percentage or in GiB and, where
available, the busiest GPU engine and dedicated graphics memory in use
across adapters. **GPU sensors** adds individual cards’ load, dedicated
memory use, temperature, fan RPM, power and memory clock where available.
Search for a card by name in the picker to pin just its readings. The
automatic layouts keep the system-wide load and memory readings.
[Windows reports GPU power as a
percentage](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/ns-d3dkmthk-_d3dkmt_adapter_perfdata).
For watts, select the corresponding HWiNFO sensor. Turn off **GPU sensors**
to keep just the basic Windows counters.

Three other sources start off.

- **EternalMonitor** shows the host’s outgoing frame rate, bandwidth and
  encode time during an active stream. A stopped stream leaves no live reading.
- **RTSS** supplies the game frame rate and average milliseconds per frame
  over the same measurement period. Enable it while RTSS is monitoring the
  game. These averages cannot measure individual stalls or 1% lows.
- **HWiNFO** supplies the temperatures, fans, power and other sensors you
  select under **Report value in Gadget** in
  [HWiNFO’s sensor settings](https://docs.rainmeter.net/tips/hwinfo/).

The dashboard keeps its choices in `hardware-dashboard.json` next to the
host settings. Samples and graphs stay in memory. Missing readings show a dash.

### A quick check anyone can repeat

1. Look for **DEV** on the connection screen. Pair the two apps. Confirm a picture appears.
2. Try your change, then disconnect and reconnect. For a second screen, verify it goes away
   when you stop. Skip steps unrelated to your change.
3. Share the build, devices, steps and result in the pull request. On the computer, copy
   the version in **Settings → Advanced → This app**. On iOS, select the version in
   **Settings → About**. `+dirty` means tracked files changed locally. For a build marked
   `local`, include `git rev-parse --short=12 HEAD` and mention any local changes.

For example, “EM Dev 0.4.0, both at `abc123`. Mac test pattern to iPhone 16 Pro simulator
over Wi-Fi. Disconnected and reconnected twice. Picture returned both times. USB untested.”

Keep pairing codes, QR codes, tokens and personal desktop content out of public reports.
If you have only one device, tell us what you could check. That still helps.

## Make a change

1. Keep each pull request to one topic on a branch from `main`.
2. Match the code around you. Write comments to explain why, not what.
3. Add or update tests with your change. Logic with timers takes an injected clock, like the existing tests.
4. Run these checks before you push (CI runs the same suite):

   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   scripts/test_ios.sh
   ```

5. If you changed streaming, repair or input behavior, run `scripts/e2e_matrix.sh` locally too. CI runs on slow hosted machines, so the 55 fps check only runs locally.

## Open the pull request

Push your branch to your fork and open a pull request targeting `sidebandstudio/EternalMonitor:main`. Select **compare across forks** if your branch doesn't appear.

Say what changed, why you changed it and which commands you ran. For hardware changes, include your GPU, OS version and iPad or iPhone model. Add screenshots for UI changes. Draft pull requests are welcome for early feedback.

If your change addresses an issue, use `Refs #<number>` in the PR description. For each issue, say what now works and what still needs work or testing. For example, if a fix works over Wi-Fi and the report also covers USB, mention that USB still needs a test. Avoid closing keywords in the PR and its commits.

## What happens next

Someone reads every pull request and replies.

After a merge, a maintainer checks each issue against the original request, follow-up comments and test results on `main`. We close it when all required changes have landed and the results cover the full request. If a related PR, device check or reproduction step is still needed, we keep the issue open.

EternalMonitor is maintained by Sideband Studio (`hello@sideband.studio`). Pull requests into `main` require an approving review from a code owner in [`.github/CODEOWNERS`](.github/CODEOWNERS), currently [@whoisaldo](https://github.com/whoisaldo). New commits dismiss earlier approvals, and the rule applies to other administrators too. Only the maintainer account has a review bypass for its own changes while it is the sole maintainer. All changes to `main` still go through a pull request.

By contributing, you agree that your work is released under the [MIT License](LICENSE).

## Rules that protect the apps

- **Change the protocol on both sides.** Wire formats live in `proto/` and `ios/EternalMonitor/Network/WireProtocol.swift`. Update both and add golden vectors in `proto/testdata/` that both suites read.
- **Keep reassembly in sync.** `ios/EternalMonitor/Network/FrameAssembler.swift` and `proto/src/reassembly.rs` mirror each other. Both must pass `proto/testdata/repair_vectors.txt`.
- **Negotiate new fields.** Gate new messages and fields behind capability bits so older builds ignore what they don't know.
- **Keep exact labels in sync.** The docs quote exact button, setting and error labels. If you rename one, update the docs in the same pull request. Update `RELEASE_NOTES.md` for user-visible changes and run `python3 scripts/testflight_notes.py` to refresh TestFlight notes.
- **Keep private data out.** Never commit pairing tokens, pairing codes, QR codes, host logs containing them or screenshots of someone's desktop. The host log records the current pairing code.
