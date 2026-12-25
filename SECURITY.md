# Security policy

## Supported versions

Security fixes go into the latest release on the [download page](https://eternalmonitor.dev/download.html). Older releases aren't maintained, so update both apps.

## Reporting a vulnerability

Report security issues privately rather than in a public issue or on Discord:

- Use GitHub's [private vulnerability reporting](https://github.com/sidebandstudio/EternalMonitor/security/advisories/new), or
- email [hello@sideband.studio](mailto:hello@sideband.studio).

Include the versions of both apps, what an attacker can do and the steps to reproduce it. Leave out real pairing tokens and codes. Give us time to ship a fix before publishing details.

## Security model

Knowing what EternalMonitor protects helps you tell whether a finding is new.

- **Encryption.** In Stable, video, audio and input travel over Wi-Fi without encryption. Use Stable on trusted local networks. This is documented and doesn't need a report. When both devices run 0.4 or newer (the Beta), the connection is encrypted.
- **Pairing.** A new device on Wi-Fi must pair using the six-digit code or the QR code before connecting. Wrong guesses are rate-limited. USB trusts physical access and needs no code.
- **Windows privileges.** The Windows host runs as the signed-in user. The installer registers two scheduled tasks that run as SYSTEM to turn the virtual display on and off.
- **Signed releases and updates.** The Windows installer, app and update helper are code-signed by Ali Younes, and each release page lists the installer's SHA-256. In-app Windows updates download over HTTPS and verify checksums before running. Beta updates also require a valid signature and reject downgrades, and Stable builds never take a Beta. Against software already running as the same Windows user, the updater adds defense in depth rather than a guarantee, since Windows doesn't treat UAC as a security boundary. Same-user races beyond that are out of scope.

## What to report

We welcome reports for anything that lets someone:

- connect or inject input without pairing;
- get a pairing token without watching an unencrypted local network;
- run code through the host, the installer or its scheduled tasks;
- crash the computer app or the iPad or iPhone app with crafted network traffic.
