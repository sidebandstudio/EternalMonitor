---
title: How it works
description: How EternalMonitor captures a screen, encodes video and audio, repairs packet loss and sends touch and Apple Pencil input back.
keywords: architecture, pipeline, dxgi, videotoolbox, metal, opus, protocol, usb, nack
---

EternalMonitor pairs a Rust host on the computer with a native Swift app on the iPad or iPhone. Both sides speak a compact binary protocol (v2) over Wi-Fi or a USB cable.

## Capture and encode

Capture, encoding and audio each run on their own thread. On Windows, DXGI captures the selected monitor or the managed virtual display (for Second screen) and writes the newest raw frame into a single latest-frame slot. If encoding falls behind, stale raw frames are skipped instead of queuing up latency.

The encoder copies that frame into its input buffer and compresses it through FFmpeg using NVIDIA NVENC, AMD AMF or Intel Quick Sync (H.264 by default, or HEVC), with software x264 as a fallback. Fresh settings feed BGRA straight to NVIDIA encoders on the GPU and YUV420P (or NV12 on Quick Sync) to other encoders. On macOS, ScreenCaptureKit captures system audio alongside screen capture. For development and CI, `ETERNAL_CAPTURE=synthetic` replaces screen capture with a moving test pattern.

A supervisor owns pipeline generations, watchdogs and restart backoff. Driver calls that can block indefinitely run under time limits in `stall.rs`. When capture or the encoder restarts, a new stream epoch resets assembly and requests a fresh keyframe without dropping the client session.

## Transport, repair and bitrate

Encoded access units move through a bounded channel so arbitrary P-frames are never dropped mid-GOP. Over Wi-Fi, the host splits each frame into numbered UDP datagrams (up to 1400 bytes) carrying session, epoch, frame sequence and timestamp headers. Over USB, those same datagrams travel through a length-prefixed EMLINK v1 tunnel to loopback port `9877` on the device. On Windows, the host talks to Apple's `usbmuxd` service on `127.0.0.1:27015`, and in 0.4 or later it reaches the device directly when that service isn't running.

On Wi-Fi, the host keeps the last 96 frames (up to 12 MiB) in a per-session history. When the device sees a later fragment arrive before an earlier one, it sends a NACK immediately and holds up to eight frames behind the gap for an RTT-aware 8 to 25 ms repair window. Every 500 ms, the device sends a `RECEIVER_REPORT` with loss, repair, queue and jitter counters, and the host adapts bitrate across a 4 to 50 Mbps ladder.

Pairing controls who may connect on Wi-Fi; USB trusts physical access. Connections are encrypted when both devices run 0.4 or later. With an older version on either side, local network traffic isn't encrypted.

## Decode, display and audio

The Swift app reassembles fragments in `FrameAssembler`, decodes bitstreams in hardware with VideoToolbox and renders NV12 frames with Metal. When the host sends separate pointer shapes and positions, the video leaves the cursor out and the device draws it directly.

For audio, Windows captures the default render endpoint with WASAPI loopback, resamples to 48 kHz stereo and encodes 20 ms Opus packets at 128 kbps. The device plays audio through a 60 to 120 ms jitter buffer and uses Opus packet-loss concealment rather than asking for lost audio packets again.

## Input back to the computer

Touch coordinates are normalized inside the active video rectangle (excluding letterbox bars) and mapped onto the desktop. Hardware keyboards send USB HID page `0x07` usages and UTF-16 text. Apple Pencil samples bypass touch throttling and arrive on Windows through a native `PT_PEN` device via `InjectSyntheticPointerInput` with pressure, signed tilt and hover. On a Mac they arrive as tablet pointer events that carry pressure and tilt. In 0.4 and later, the same session also carries Deck button state and the Windows 11 virtual webcam feed.

## Read deeper

- [ARCHITECTURE.md](https://github.com/sidebandstudio/EternalMonitor/blob/main/ARCHITECTURE.md) covers every packet type, session timeout and subsystem.
- [docs/decisions.md](https://github.com/sidebandstudio/EternalMonitor/blob/main/docs/decisions.md) records why each part works the way it does, with measurements.
- [Build from source](build.md) shows how to compile and run the test suites locally.
