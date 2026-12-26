# Beta testing (organizer notes)

Notes for coordinating a beta test across mixed hardware. Testers follow
`SETUP.md`, and the app itself shows how to connect. This file is for you, the
person handing the build out.

## Hand out the installer, not the zip

Build `EternalMonitor-Setup.exe` with `scripts/build-installer.ps1` and send that single
file. The tester double-clicks it, approves one Windows (UAC) prompt, and gets the host,
FFmpeg, and the virtual display driver installed in one run — no unzip, no manual driver
steps. To bundle the driver, drop the signed setup into `installer/vendor/vdd/` first (see
that folder's `README.txt`); without it the build still works but produces an app-only
installer and the extended-display option won't appear.

## The Beta channel (Windows)

Beta is the newest Windows build with every fix that has landed, built every
night, without waiting for a release. It is for testing, and anyone can go
back to Stable by running the Stable installer over it.

- **Where it comes from:** `.github/workflows/nightly.yml` runs on main at
  07:41 UTC. It builds the newest `release/*-candidate` branch with commits main
  lacks, else main; the `NIGHTLY_BRANCH` repository variable overrides that.
  It skips a night when that branch has not moved since the last Beta build
  that finished publishing, so a night that stopped partway is redone.
  The build is the same as `release.yml`'s: same pins, diagnostics, secret scan
  and, once configured, signing.
- **Version:** `<next>-beta.<YYYYMMDD>.<run>`, for example
  `0.3.4-beta.20261030.12`, shown in Settings and in diagnostics. `<next>` is
  the host's version when it is ahead of the stable release in
  `docs/latest.json`, else that release's next patch. It sorts below `0.3.4`,
  so Beta users get the next Stable release from the normal update prompt.
  Stable users are offered a Beta build only when they asked for it.
- **Updates on Beta:** a Beta build, or a Stable one with **Get Beta updates** on, also reads the `beta` release below and
  offers the newer of that Beta and the next Stable release, with the same
  question and helper as a Stable update. Beta updates are signed and
  verified against a public key pinned in the app: the release must carry
  `beta-manifest.txt` and its Ed25519 signature `beta-manifest.sig`, and the
  manifest's version, SHA-256 and size must match the release body
  `nightly.py` writes, GitHub's digest of the installer and the downloaded
  file. The nightly does not sign; until a build is signed, Beta installs are
  offered no Beta. After a nightly publishes, open its run (Actions, Beta
  builds) and copy **Installer SHA-256** and **Version** from the Publish
  job's summary, "Beta build to sign": the hash the Windows installer job
  computed for the build it scanned, which Publish checks against the file
  it uploads. Then run
  `scripts/sign_beta_manifest.py --sha256 <hash> --version <version>` with
  the signing key on stdin. It refuses a release that names another
  installer or version, checks the release's parts agree, signs, checks the
  signature with the pinned key, uploads both files and verifies them;
  `--verify-only` checks what is published. A signed Beta older than one an
  install has already seen is refused, so taking a bad Beta back means
  signing a newer build, not re-signing an older one.
  Later covers the Betas of the next nights too. Settings, **Try the Beta**,
  **Get Beta updates** turns this on in a Stable build, where it is off until
  someone asks for it, and off in a Beta build. A choice made there stays when
  a Stable release replaces the Beta. For everybody else the switch is on
  in the Beta and off after that release, on purpose: many install a Beta for
  one fix and don't want the next one.
  Betas built before this arrived can't update themselves, so their testers
  install one newer Beta by hand.
- **On GitHub:** each build is a pre-release tagged `beta-<YYYYMMDD>-<sha>`,
  titled like "EternalMonitor 0.3.4 beta (Oct 30, 2026)". The newest 7 are
  kept. The pre-release `beta` always holds the newest, so this link never
  changes:
  https://github.com/sidebandstudio/EternalMonitor/releases/download/beta/EternalMonitor-Setup-beta.exe
  Nothing here starts with `v`, so no build triggers the release or
  TestFlight workflows, and none becomes GitHub's latest release.
- **For support:** to give a customer a fix before its release, send
  https://eternalmonitor.dev/download.html?channel=beta (the page shows the
  build's version, date and commit) or the link above. Once the fix ships,
  they get the release through the app as usual. iPad betas still come
  through TestFlight, below.
- **Run it by hand:** Actions, Beta builds, Run workflow. On main it publishes;
  tick **dry_run**, or pick another branch, to build and scan without
  publishing.

## Getting a tester onto the iPad app (TestFlight)

A tester needs no Xcode and no developer account. They need the TestFlight
app from the App Store and the public invite:
https://testflight.apple.com/join/ppc9QfXc

### Current setup

The [download page](https://eternalmonitor.dev/download.html) lists the current
Windows installer and the iPad build available to external testers. The
`FriendsExternal` group has a public link and automatic tester notifications.
Verify the build's external testing status in App Store Connect before announcing it.

For everyday use, install [EternalMonitor from the App Store](https://apps.apple.com/app/id6774838098).
The App Store and TestFlight can have different builds of the same version.

### Automated archive and upload

The `TestFlight` workflow runs on every pull request without signing credentials.
It also accepts `workflow_dispatch` and `v*` tags. Missing secrets produce an
unsigned Release archive as a compile check. This archive cannot be installed
through TestFlight. A signed workflow exports directly to App Store Connect.

Every workflow run uses build number `100 + GITHUB_RUN_NUMBER`; Xcode's automatic
build-number rewriting is disabled. A tag such as `v0.3.2-rc.1` must match
`MARKETING_VERSION: "0.3.2"`. To upload again, start a new workflow dispatch rather
than rerunning an already uploaded build number.

Add these repository Actions secrets in GitHub Settings:

| Secret | Value |
| --- | --- |
| `ASC_KEY_ID` | App Store Connect team API key ID |
| `ASC_ISSUER_ID` | The team's issuer UUID |
| `ASC_KEY_P8` | Base64 of the complete `.p8` private key |

Use an App Manager or Admin team API key with access to this app and signing.
Automatic signing first uses Xcode's cloud-managed distribution path. If the
team refuses cloud signing, add `IOS_DIST_P12_BASE64` and
`IOS_DIST_P12_PASSWORD` for an exported Apple Distribution certificate and its
private key, plus `IOS_PROVISION_PROFILE_BASE64` containing the base64-encoded
App Store distribution profile for that certificate and `com.eternal.monitor`.
The archive keeps automatic development signing; export uses the distribution
certificate and profile explicitly. The script imports the certificate into a
temporary keychain, validates and installs the profile, then removes both and
restores the original keychain search list on exit. The API key is
still needed for provisioning and upload. [Apple's cloud signing guide](https://developer.apple.com/help/account/certificates/cloud-managed-certificates/)
and [GitHub's certificate guide](https://docs.github.com/en/actions/how-tos/deploy/deploy-to-third-party-platforms/sign-xcode-applications)
describe the two paths.

Run `gh workflow run testflight.yml --ref main` after the workflow reaches main.
The workflow summary states `dry` or `upload`, the version and build number.
Its `EternalMonitor-iPad-<build>` artifact contains the archive, logs and test notes.

### Local equivalent on devbox1

The installed Xcode 16.4 can prove the unsigned Release archive compiles:

```bash
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer \
  BUILD=106 scripts/testflight-local.sh --dry-run
```

App Store Connect has required Xcode 26 and the iOS 26 SDK since April 28, 2026,
and the app fills the screens of iPhone Duo from the iOS 27.1 SDK on.
The hosted workflow selects Xcode 27.1. A local upload requires a separately
installed Xcode 27.1 or later and an explicit `DEVELOPER_DIR`; the simulator suite
uses Xcode 16.4 and iOS 18.6. [Apple's SDK requirements](https://developer.apple.com/news/upcoming-requirements/)

Place the key at `~/private_keys/AuthKey_<ID>.p8`, then select an unused build
number above the last uploaded build:

```bash
DEVELOPER_DIR=/Applications/Xcode_27.1.app/Contents/Developer \
  ASC_KEY_ID=<ID> ASC_ISSUER_ID=<issuer-uuid> BUILD=<unused-number> \
  scripts/testflight-local.sh
```

Add `--app-store` for the build sent to App Review. It sets `EMDistribution` to
`AppStore`, so the app never mentions TestFlight or the beta, and the review
step leaves it out of TestFlight groups. The workflow's `app_store` input does
the same. App Review runs store builds in the sandbox TestFlight uses, so the
app can't tell the two apart at run time.

The wrapper generates the Xcode project and runs these two operations with the
selected key. The export plist's `destination: upload` performs the upload:

```bash
xcodebuild -project ios/EternalMonitor.xcodeproj -scheme EternalMonitor \
  -configuration Release -destination 'generic/platform=iOS' \
  -archivePath build/testflight/EternalMonitor.xcarchive CURRENT_PROJECT_VERSION="$BUILD" \
  -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
  -authenticationKeyPath "$HOME/private_keys/AuthKey_${ASC_KEY_ID}.p8" \
  -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID" archive
xcodebuild -exportArchive -archivePath build/testflight/EternalMonitor.xcarchive \
  -exportOptionsPlist ios/exportOptions.plist -exportPath build/testflight/export \
  -allowProvisioningUpdates -authenticationKeyPath "$HOME/private_keys/AuthKey_${ASC_KEY_ID}.p8" \
  -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID"
```

Prefix these commands with the selected `DEVELOPER_DIR` or export it in that
shell. Neither path switches the developer account used by this workspace.

### Then, in App Store Connect

A tag or manual run of `.github/workflows/testflight.yml` does steps 1, 3 and
4 itself in its **External TestFlight review** job, with
`scripts/testflight_review.py`: it waits up to 30 minutes for processing, sets
the en-US "What to Test" from `ios/TESTFLIGHT_NOTES.md`, adds the build to
every external group of the newest approved build and submits it for Beta App
Review. If that build is in no external group, the new build joins none and
is not submitted; `review.json` then says `NO_EXTERNAL_GROUP`. The job's
`EternalMonitor-iPad-review-*` artifact holds `review.json`. Pull request runs
skip the job.

If only the review failed, choose **Re-run failed jobs** on the run, or re-run
just the **External TestFlight review** job. That retries the review alone, and
finished steps pass. Do not re-run all jobs or the archive job: it would upload
the same build number again, which App Store Connect refuses. By hand, or for
a first build:

1. TestFlight tab, wait for the build to finish processing (usually a few
   minutes; you get an email).
2. Check the build's export-compliance status. The app declares
   `ITSAppUsesNonExemptEncryption` as false. A stream between two 0.4 devices
  is encrypted. Check the declaration again if the app’s use of encryption changes.
3. Create an external testing group, add the build, and fill in "What to
   Test" from `ios/TESTFLIGHT_NOTES.md`. Regenerate that file with
   `python3 scripts/testflight_notes.py` after changing the current release notes.
4. Submit for Beta App Review. The first build for external testers is
   reviewed by Apple; wait for its result before sharing the external invite.
5. Once approved, enable the group's public link and send that to your
   tester. Anyone with the link can install; you can cap the number of
   testers on the same screen. Paste the resulting `https://testflight.apple.com/join/...`
   link into `docs/download.html` as the `testflight-link` href. Keep the
   review status beside it accurate. The current link is
   `https://testflight.apple.com/join/ppc9QfXc`.

### Publish available updates

Keep [the update manifest](https://eternalmonitor.dev/latest.json) and the
download pages in the same pull request. Publish Windows once the stable
installer is available and works with the current iPad app. If a feature
requires a newer iPad app, wait until people can install it.

Publish the iPad entry only after Apple approves the build for external
testing. It can trail Windows during review. Use the TestFlight build number
even if the App Store has a newer build.

1. Run `python3 scripts/latest_json.py publish --windows 0.3.4 --ipad 0.3.4
   --build 401`, with an optional `--note` (one line, at most 200
   characters) and `--not-recommended`. It reads the SHA-256 from the GitHub
   release and checks it against the asset's digest, checks in App Store
   Connect that Apple approved the build (set `ASC_KEY_ID`, `ASC_ISSUER_ID`
   and `ASC_KEY_PATH`), and writes `docs/download.html`, `docs/latest.json`
   and the Stable version in `docs/llms.txt`. For Windows alone, omit
   `--ipad` and `--build`. For TestFlight alone, omit `--windows`.
   It also reads https://eternalmonitor.dev/latest.json and refuses anything
   older than what is live there, since this checkout's copy may be behind;
   `--skip-live-check` goes ahead when the site cannot be read.
   What the update brings, in all 11 languages, comes from
   `i18n/whats-new/<version>.json`. `scripts/check_whats_new.py` checks that
   file, and CI fails when the host's version has none.
2. It runs `scripts/check-versions.sh`, which fails when the two files
   disagree (CI runs it on every pull request), and prints the git commands
   for the pull request.
3. After the merge, Windows hosts see the update within a day and iPads within
   four hours. A host refuses to install when `latest.json` and the release body
   disagree on the SHA-256, so keep the release body as the workflow wrote it.

### Roll back a bad release

`python3 scripts/latest_json.py rollback --windows 0.3.2 --ipad 0.3.2` points
the same files at an earlier published release: the Windows SHA-256 from its
GitHub release, the iPad build from the history of `docs/latest.json`.
Nobody already on the bad release is prompted, since the apps only offer a
newer version; it stops new prompts for the bad one. The iPad may not lead
Windows, so roll back both when both moved. Merge the printed pull request.

Internal testers skip review entirely and get builds immediately, but they
must be users on your App Store Connect team, so that route only makes sense
for people you want inside the developer account.

### What to send the tester

- [Windows installer](https://eternalmonitor.dev/download.html)
- [iPad TestFlight invitation](https://testflight.apple.com/join/ppc9QfXc)

Tell them where feedback goes: the form at
https://eternalmonitor.dev/download.html#feedback (it opens their mail app
addressed to hello@sideband.studio), TestFlight's Send Beta Feedback, or a
GitHub issue.

Use the versions listed on the download page. v0.1 and v2 builds cannot stream
together. v0.3 keeps the v2 prefix and negotiates new features.

## Second screen vs mirror

By default the iPad mirrors the primary screen. To test the iPad as a real extended desktop:
on the host's home page, click **Second screen** (also in the small window next
to the clock). A running stream restarts by itself. Dragging a window past the edge of the main screen should
land it on the iPad. The virtual monitor is created **on demand and only while the iPad is
connected** — there is intentionally no second display when idle, so don't expect to see it in
Windows Display settings before connecting. The iPad shows the mirrored main screen first and
switches to the second screen once Windows has added it. If the extended display can't start, the host shows an
amber "The second screen couldn't start" banner and mirrors the primary screen — re-run the installer
so its display task is registered.

## Build parity and release status

Record both versions and the TestFlight build number. When testing a feature
that needs changes on both devices, use the builds from the same release.
v0.3.0-rc.1 passed the automated
gates on the reference PC and a physical iPad on 2026-09-24; see
`docs/hardware-verification.md`. The checks there that need a person are what testers
should focus on. Do not present an unsigned archive or older release as the
finished v0.3 product. Point new testers to `SETUP.md`.

## What to test in v0.3

Use `docs/hardware-verification.md` for the complete checklist and expected results.

- Pair with a wrong code, then the correct code; reconnect from Keychain, scan
  the token QR, regenerate the token, and exercise the failed-code cooldown.
- Verify H.264 and opt-in HEVC hardware decode on the iPad. Check the host's
  actual encoder and software-fallback banner.
- Connect by WiFi, attach USB and accept Trust, then unplug/replug. Record the
  USB card and link badge throughout. The cable and Apple device-service path
  has not been proven by the loopback tunnel tests.
- Play PC audio, change the default Windows output, mute on the iPad, and
  compare audio/video timing. Report endpoint, buffer and loss statistics.
- Type through both keyboards; test Ctrl shortcuts, sticky modifiers, arrows,
  pointer buttons/scroll, Pencil position/hover and touch in every corner.
  Test Apple Pencil pressure and tilt in a Windows Ink app; see
  `docs/pencil-drawing.md`.
- Background/resume, kill/restart the host, and move toward poor WiFi coverage.
  Watch repaired fragments separately from unrecovered drops and latency.
- Try the extended display at 120 Hz on a ProMotion iPad; record the achieved
  decode rate rather than assuming the requested rate was reached.

## USB tester setup

Use a data cable, unlock the iPad and accept Trust This Computer. Keep the
EternalMonitor app open, and the first time the PC's window too. Try it with
Apple Devices closed, open and not installed. With it closed, the host reaches
the iPad by itself. With it open, the host uses Apple's service, which listens
at 127.0.0.1:27015. The app listens on iPad loopback port 9877. Do not open
that iPad port to the LAN. If the cable doesn't connect, record what the host's
window says and which way the log names (`usb_way`, `usb_trouble`).

## GPU coverage

Test NVIDIA NVENC, AMD AMF and Intel QSV separately. The reference PC has NVENC
and AMF; QSV needs another tester. Keep H.264 and YUV420P as defaults. The BGRA
option needs both color comparison and ten-minute NVENC/AMF runs before its
baseline can change. AMF normalization, startup-IDR retries and forced-intra
handling remain in place.

On a PC with an AMD GPU, run the AMF encoder tests from a source checkout
before signing off an AMD build:

```powershell
$env:ETERNAL_AMF_TEST = "hardware"
cargo test -p eternal-host --locked --test amf_encoder
```

They open `h264_amf` and `hevc_amf` on the installed driver, request a
keyframe in the middle of a GOP, change the capture size mid-stream, and
decode every packet with FFmpeg. CI runs the same file with `fallback`. That
proves a PC without an AMD driver drops to libx264 instead of failing.

With `ETERNAL_AMF_TEST` unset, machines whose FFmpeg has no AMF skip the
hardware cases. Use `hardware` for AMD sign-off and retain the GPU model,
AMD driver version, Windows build and FFmpeg version with the test output.
These synthetic-frame tests exercise the encoder. Run the existing
`R-amf-h264` and `R-amf-hevc` reference-PC rows for desktop capture and iPad
decoding, and check reconnects on an idle desktop over both Wi-Fi and USB.
Also resize the captured display up and down during a stream, then test
lock/unlock and display sleep/wake for capture recovery on that driver.

An amber software-fallback banner means a hardware encoder failed to open.
Capture that error before changing drivers or settings. A fallback that produces
video is not proof that the requested hardware encoder worked.

## Evidence to collect

1. GPU, active codec/input format, capture display/resolution, both versions,
   iPad model/iPadOS, WiFi/USB and requested/effective FPS.
2. Copy logs from the host's Performance page (Settings → Advanced), or collect
   `%APPDATA%\EternalMonitor\logs\eternal-host-session.log` and `.1`/`.2`.
3. App diagnostics and a recording or screenshot of the visible failure.
4. For an AMF H.264 investigation, explicitly enable `ETERNAL_AMF_DIAG=1` before
   launch and retain `%APPDATA%\EternalMonitor\diagnostics\amf-first-120-packets.h264`
   plus its validation log. Capture is opt-in; ordinary runs do not create it.

Pairing tokens and token-bearing QR codes grant access. Redact them before
posting evidence publicly. Keep screenshots of a tester's desktop private.

## Troubleshooting and known limits

The installer creates a UDP firewall rule (v0.3.3 and older also created a TCP rule). For an older install or
another security product, check the host's allowed-app rule and network profile.
Guest networks and subnet boundaries can block discovery; try a reachable manual
LAN address. Use the packet/repair, encoder and decoder diagnostics to distinguish
network trouble from resource pressure or a codec problem.

Video NACK repair, USB framing and audio are implemented. They do not replace the
pending hardware campaign. FEC remains deferred. With a version older than 0.4 on
either side the connection is not encrypted; pairing is then access control on a
trusted network, not confidentiality. HEVC and BGRA remain opt-in.
Neither the simulator's software decoder nor its refresh rate proves hardware
decoding or 120 Hz on a physical iPad.
