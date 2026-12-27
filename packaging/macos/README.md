# EternalMonitor for Mac: the app bundle

`build-app.sh` builds `target/macos/EternalMonitor.app` (bundle ID `com.sidebandstudio.eternalmonitor.machost`) from the release host, then checks it with `verify-app.sh`. `run-app.sh` runs it in the logged-in GUI session: `run-app.sh try` builds and starts it, and `run-app.sh quit` quits it and says whether everything it made is gone. That is a development build: signed with an Apple Development certificate and only for Macs of the team. `release-app.sh` makes the copy for everybody else; see "For other people".

## What the build does

1. `build-ffmpeg.sh` builds FFmpeg 7.1 and Opus from their pinned sources, for macOS 14, with nothing in them but VideoToolbox and Opus encoding, scaling and resampling. It is LGPL: no x264, no x265, none of FFmpeg's GPL parts. The Mac host encodes with VideoToolbox itself and has never used a software encoder. The result stays in `target/macos/ffmpeg` until the script changes.
2. `cargo build --release -p eternal-host` for macOS 14 with those libraries. Source files are named from the repository, so no folder of this Mac is in the app.
3. Lays out the bundle: the host as `Contents/MacOS/EternalMonitor`, the five libraries in `Contents/Frameworks`, an icon made from the window icon, `Info.plist` with the version from `host/Cargo.toml` (macOS takes only its numbers, so a Beta's whole version is in `CFBundleGetInfoString`), and `Contents/Resources/Licences.txt` with the licences of everything in it (`scripts/licences.py`).
4. `verify-app.sh --unsigned` checks what is in it: exactly these libraries, no link to anything else but macOS, no older macOS promised than the code needs (`scripts/min-macos.sh`), the Info.plist keys, the licences, and that no folder or user of this Mac is named anywhere.
5. `sign-app.sh` signs every library, then the app, with the hardened runtime and `EternalMonitor.entitlements`, which is empty: the file says why each entitlement the host might seem to need isn't needed. `verify-app.sh` then also checks the signature, the designated requirement, the team and the hardened runtime. With a provisioning profile it is `Keychain.entitlements` instead; see "Private connections".

It is for Macs with an Apple chip. The tests use Homebrew's FFmpeg 7, which has the decoders and x264 they need.

## Signing

The certificate is "Apple Development: Created via API (4Z7KFJ8DWZ)", team 9X79V37Q89, in its own keychain (`~/Library/Keychains/em-mac-dev.keychain-db`). Its password is read from a file by `scripts/keychain-unlock.c`, so it never appears in any process's arguments or environment.

Shells started by launchd's Background session can't sign: there, the Security framework looks only at the System keychain domain, and codesign's trusted-identity search fails. `scripts/gui-run.sh` runs a command in the GUI (Aqua) session as a one-shot LaunchAgent and waits for it. `scripts/sign-in-session.sh` runs there: it unlocks the keychain, signs, verifies and locks the keychain again when it ends. `sign-app.sh` also locks it again from its own exit trap, after success, failure or interruption.

A Mac without the certificate can build but not sign. There, `build-app.sh --no-sign` stops after step 4; copy the app to the Mac that has the certificate, run `sign-app.sh` on it and copy it back. Copy with something that keeps links and modes, such as `rsync -a` or `tar`, and don't send it through a browser or AirDrop: those mark it as downloaded, and macOS then refuses to open it because it isn't notarized.

The designated requirement pins the bundle ID and this certificate, so the Screen Recording, Accessibility and Local Network permissions survive rebuilds.

## Private connections

The keys of paired devices are in the Keychain, in the app's own access group. macOS gives an app one only through a provisioning profile, and ends an app at launch whose profile doesn't fit. `sign-app.sh`, and with it `release-app.sh`, takes the profile from the environment:

- `EM_PROVISIONING_PROFILE`: the file with the Developer ID profile for the bundle ID `com.sidebandstudio.eternalmonitor.machost`. It works on every Mac and only with the Developer ID certificate, so only a copy from `release-app.sh` can have it.

The app is then signed with `Keychain.entitlements`: the application identifier and the only keychain access group, both `9X79V37Q89.com.sidebandstudio.eternalmonitor.machost`, and the team. `verify-app.sh` checks that the profile allows them for this certificate and hasn't ended.

A development copy has no profile and so no private connection. It takes no connection at all, and its window says why, unless `settings.json` has `"transport_v3": false`.

## For other people

`release-app.sh APP` turns an app from `build-app.sh --no-sign` into `EternalMonitor-<version>.dmg` beside it: signed with a Developer ID and a secure timestamp, checked by Apple (notarized), packed with a link to Applications, and the image signed and checked too. The image opens as a window with a picture behind the two (`disk-window.py`; `installer/assets/draw.py` draws the picture). Apple's answer is attached to both, so a Mac that downloads it asks only whether to open something from the internet, also when it is offline. At the end Gatekeeper is asked (`spctl`).

It needs, in the environment:

- `EM_SIGN_IDENTITY`: the "Developer ID Application" certificate, by SHA-1 or name. `EM_SIGN_KEYCHAIN` and `EM_SIGN_PASSWORD_FILE` if it isn't in the development keychain.
- `EM_PROVISIONING_PROFILE`, for private connections: see above.
- `EM_NOTARY_KEY_FILE`, `EM_NOTARY_KEY_ID` and `EM_NOTARY_ISSUER`: the file with an App Store Connect API key, its ID and the issuer ID. `notarytool` reads the key from the file.

The development copy and this one have the same bundle ID but different certificates. macOS ties each permission to the certificate, so after replacing one with the other the switches in System Settings still look on but no longer count. Remove EternalMonitor there with the minus button under Screen Recording and Accessibility, open the app and allow it again. Updates from one copy to a newer one with the same certificate keep the permissions. Settings, paired devices and logs stay in either case. Only keep one of the two on a Mac.

## Running it

`run-app.sh start` opens the app with `open` in the GUI session, so macOS attributes its permissions to the app itself. `run-app.sh stop` sends SIGTERM: the window closes and the host's usual teardown runs (held keys go up, the device hears goodbye, the second screen's display is removed, mDNS says goodbye). Cmd+Q, Quit in the Dock, closing the window, signing out and shutting down run the same teardown. `run-app.sh gone` checks after any of them that nothing is left. Settings and logs are in `~/Library/Application Support/EternalMonitor/`.

The Mac host has no updates yet: it never checks for, downloads or installs one, and Settings shows only its version. Rebuild to update it.

Second screen is on by default: a connected device gets a display of its own. The switch at the top of Stream writes `mac_second_screen` in `settings.json`; while it's off, the device shows the main display. A settings file saved by an earlier build that never named it stays off.

The app needs three permissions, all in System Settings > Privacy & Security. The window says which one is missing in one sentence, with a button that opens its page, and the sentence goes away by itself once the permission is there. macOS asks its own question the first time each button is clicked. It asks about Local Network by itself, the first time the app announces the Mac there.

- **Screen Recording**, to see the screen. Until it is on, the device shows a sentence that says what to do on the Mac. macOS tells the app only when it opens again, so after a visit to System Settings the button is Reopen EternalMonitor. Newer macOS versions ask again from time to time.
- **Local Network** (macOS 15 and later), so a device finds the Mac. The app sends nothing there before Screen Recording is on. A cable works without it.
- **Accessibility**, so touch, Pencil and keyboard control the Mac. Streaming works without it, and the device then hides those controls.

Automation streams a test picture instead: `ETERNAL_CAPTURE=synthetic` captures nothing, controls nothing and creates no display.
