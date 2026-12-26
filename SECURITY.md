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

- Between versions 0.4 and newer, the stream is encrypted, and every device has a
  key of its own. With an older version on either side, video, audio and input
  cross the local network in the clear, and someone who can watch the network can
  read the stream and the pairing token. This is documented; it does not need a
  report.
- Pairing controls who may connect. A new iPad on Wi-Fi needs the host's six-digit
  code or its QR token. The host limits wrong guesses, and the iPad keeps the token
  in its Keychain. USB connections trust physical access and need no code.
- The Windows host runs as the signed-in user. It turns the virtual display on and
  off through two scheduled tasks that the installer registers to run as SYSTEM.
- AI agents reach the app only after its user turned that on and connected them, and
  only from the same user account on the same computer. Each has its own key, which
  is kept in the agent's own settings. An agent can change the picture, the device's
  own settings and the buttons, and nothing about pairing, keys, microphones,
  private connections, updates or administrator rights. It can't remove, rename or
  imitate the buttons for a microphone, recording or going live. Other software already
  running as the same user is outside this limit.
- The Windows installer, the app and its update helper are code-signed by Ali Younes.
  Each release page also lists the installer's SHA-256.
- In-app updates (Windows) trust the network for nothing: the host fetches over
  HTTPS from an allowlist of GitHub hosts, and the installer must match the
  SHA-256 in both eternalmonitor.dev/latest.json and the GitHub release. A Beta
  build may also update to the newer Beta from the fixed `beta` GitHub release.
  Beta updates are signed: the release must carry a manifest with a valid
  Ed25519 signature by a public key pinned in the app, made with a key the
  release workflows don't have, and the manifest's version, SHA-256 and size
  must match the release body, GitHub's digest of the installer and the
  downloaded file. Without a valid signature no Beta is offered, and a signed
  Beta older than one the install has already verified is refused, so an old
  signed release can't be replayed to hold testers back. Stable builds never
  take a Beta. Against
  other software already running as your Windows user, the updater adds defense
  in depth rather than a guarantee. Its helper loads DLLs only from System32 and
  imports only Windows system libraries. It inherits only its output pipe from
  the host, and Setup and the restarted app inherit no handles from it. It refuses an update folder reached
  through a link and keeps the installer open so it can't be changed. Setup
  starts suspended and runs only if it is the verified file. If the old host
  takes more than 60 seconds to close, Setup does not run, but the helper keeps
  waiting for that process and starts the app once it exits, however late: a
  start while the old host still runs would only show its window and quit,
  leaving nothing running when it finally closed. Microsoft does not
  treat UAC as a security boundary, and such software could ask for elevation
  itself, so same-user races beyond these are out of scope.

## What to report

We welcome reports for anything that lets someone:

- connect or inject input without pairing;
- get a pairing token without watching an unencrypted local network;
- run code through the host, the installer or its scheduled tasks;
- crash the computer app or the iPad or iPhone app with crafted network traffic.
