---
title: Build from source
description: Build EternalMonitor on Windows, macOS and iPadOS, run the test suites and configure host environment variables.
keywords: build, compile, rust, swift, ffmpeg, xcodegen, tests, environment variables
---

Build the Rust host (`host/`), the `eternal-wire` protocol crate (`proto/`) and the Swift iPad app (`ios/`) from the [EternalMonitor repository](https://github.com/sidebandstudio/EternalMonitor).

## Quick setup

Run one command to set up your local build environment.

On macOS and Linux:

```bash
git clone https://github.com/sidebandstudio/EternalMonitor
cd EternalMonitor
scripts/setup.sh
```

On Windows:

```powershell
git clone https://github.com/sidebandstudio/EternalMonitor
cd EternalMonitor
scripts\setup.ps1
```

## Test a change with EM Dev

The blue **EM Dev** app keeps its own settings and pairings. Quit the installed desktop host first, including its tray icon. Use the [EM Dev guide](https://github.com/sidebandstudio/EternalMonitor/blob/main/CONTRIBUTING.md#test-with-em-dev) to run the Windows host, a Mac test pattern or an iPhone or iPad simulator. Include the revision from each app and what happened when you share a result.

## Build on Windows

You need Windows 10 version 1809 or later (64-bit) or Windows 11, Rust 1.98.0 (pinned by `rust-toolchain.toml`, MSVC toolchain), an FFmpeg **7.1 shared** SDK and LLVM/libclang for bindgen.

Point `FFMPEG_DIR` at your FFmpeg 7.1 shared SDK (the folder containing `bin\avcodec-*.dll`), then build and run:

```powershell
$env:FFMPEG_DIR = "C:\ffmpeg"
cargo build --release -p eternal-host
.\target\release\eternal-host.exe
```

Pass an optional port number as an argument to `eternal-host.exe` (default `9876`).

The host is a Windows GUI program, so it opens no console window. Started from a terminal, it prints its log there while the prompt returns right away; `cargo run -p eternal-host` waits for it to exit. With `ETERNAL_HEADLESS=1` and redirected output (`> host.log`), it opens its own console, so press Ctrl+C in that window or use Task Manager. `scripts\win\Stop-Host.ps1` stops hosts started by `remote.sh run-host` and leaves others running.

To package a release on Windows, run `scripts\build-installer.ps1` with Inno Setup and the same `FFMPEG_DIR` for `EternalMonitor-Setup.exe`, or `scripts\package.ps1` for a bare zip.

## Build on macOS

On macOS, `ETERNAL_CAPTURE=synthetic` swaps screen capture for a test pattern and turns Mac control off, so it needs no permissions while running the real protocol, encoder, transport and supervisor. Without it, the host shares and controls your Mac as [the Mac app](https://github.com/sidebandstudio/EternalMonitor/blob/main/packaging/macos/README.md) does.

```bash
brew install ffmpeg@7 pkgconf xcodegen
export PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@7/lib/pkgconfig
cargo test --workspace
ETERNAL_CAPTURE=synthetic cargo run -p eternal-host
```

If Xcode's command-line tools are selected as your developer directory, prefix Xcode commands with `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`.

## Build the iPad app

`project.yml` is the source of truth for the Xcode project. Generate it and run the simulator test suite:

```bash
cd ios
xcodegen generate
xcodebuild test -project EternalMonitor.xcodeproj -scheme EternalMonitor \
  -destination 'platform=iOS Simulator,name=iPad Pro 11-inch (M4)'
```

To run on a physical iPad, open the generated `EternalMonitor.xcodeproj` in Xcode and choose your own signing team.

## Run the tests

Run the Rust checks and iPad unit and UI tests before opening a pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
scripts/test_ios.sh
```

Run the end-to-end and soak suites on macOS:

```bash
./scripts/e2e_ios.sh
EM_CODEC=hevc ./scripts/e2e_ios.sh
scripts/e2e_matrix.sh
scripts/soak.sh 1800
```

- `./scripts/e2e_ios.sh` runs the synthetic host against the iPad simulator in H.264 (or HEVC with `EM_CODEC=hevc`).
- `scripts/test_ios.sh` runs iPad unit and UI tests.
- `scripts/e2e_matrix.sh` covers UDP, loss, burst, USB, audio, pairing, input and lifecycle.
- `scripts/soak.sh 1800` runs a 30-minute frame-rate and memory check.

Each row checks decoded frame rate (at least 55 fps), drops, repairs and rendered pixels. `e2e_matrix.sh --real` runs the Windows hardware rows through `scripts/win/`; read [scripts/win/README.md](https://github.com/sidebandstudio/EternalMonitor/blob/main/scripts/win/README.md) first. CI runs the Rust suites on Linux, macOS and Windows, the iPad tests and a streaming system test on every pull request.

## Host environment variables

| Variable | Effect |
| --- | --- |
| `ETERNAL_ENCODER` | Force an encoder (`h264_nvenc`, `h264_amf`, `h264_qsv`, `libx264`) |
| `ETERNAL_HEVC` | `1` or `0` overrides the HEVC preference |
| `ETERNAL_FPS` | Override the host frame rate; the iPad's preference still caps it |
| `ETERNAL_INPUT` | Encoder input: `automatic` (default: BGRA for NVIDIA, YUV420 for others), `yuv420`, `auto` or `bgra` |
| `ETERNAL_MAX_DGRAM` | Media datagram size, 576 to 1400 bytes |
| `ETERNAL_CAPTURE` | `synthetic` swaps screen capture for a generated test pattern; on a Mac it also turns control off |
| `ETERNAL_SYNTH_SIZE` | Synthetic capture size as `WxH`, 16x16 to 7680x4320 (default 1280x720) |
| `ETERNAL_AUDIO` | `synthetic` selects the deterministic audio test source |
| `ETERNAL_HEADLESS` | `1` runs without the window; Ctrl+C shuts down cleanly |
| `ETERNAL_ABR` | `0` disables adaptive bitrate |
| `ETERNAL_VDD_TIMEOUT_SECS` | How long to wait for the virtual display to attach (default 30) |
| `ETERNAL_AMF_DIAG` | `1` writes AMF bitstream diagnostics |
| `ETERNAL_LEGACY_PTS` | `1` restores the old frame-counter timestamps |
| `ETERNAL_DROP`, `ETERNAL_REORDER`, `ETERNAL_JITTER_MS` | Test only: inject loss, reordering or jitter |
| `ETERNAL_FORCE_IDR_PERIOD` | Test only: request a keyframe on every Nth captured frame, to test keyframe bursts. AMD encoders (AMF) ignore it |
| `ETERNAL_USB_DIRECT` | Test only: a TCP endpoint in place of the USB tunnel. Read only by debug builds and builds with the `usb-direct` feature |

See [How it works](how-it-works.md) for the pipeline design, or [Help make it better](contribute.md) to send a pull request.
