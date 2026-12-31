# Contributing to EternalMonitor

Thanks for helping. Every kind of contribution is welcome: bug reports, feature
requests, questions, docs, translations, tests, fixes and new features. Pull
requests are welcome, big or small, and you don't need permission to start one.
For a large change, a short note in an issue or on the
[Sideband Discord](https://discord.gg/Xc7NykBZ6z) helps us agree on the approach
early.

## Good first contributions

- Issues labelled
  [good first issue](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue)
  are small and self-contained, and a good way to learn the code.
- [ROADMAP.md](ROADMAP.md) lists the larger work that is coming. A pull request
  for anything there is welcome.
- An [issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose)
  for a bug, an idea or a feature you would like. Anything goes, from a typo to a
  new feature.
- A [compatibility report](https://github.com/sidebandstudio/EternalMonitor/issues/new?template=compatibility.yml)
  needs no code. Tell us how EternalMonitor runs on your PC and iPad, and with
  your permission it goes on the
  [compatibility page](https://eternalmonitor.dev/compatibility.html).

## Fork the repository

Anyone with a GitHub account can contribute. [Fork EternalMonitor](https://github.com/sidebandstudio/EternalMonitor/fork)
to your own account, then clone your fork and create a topic branch from `main`.
You do not need write access to Sideband's repository.

Push your branch to your fork and open a pull request targeting
`sidebandstudio/EternalMonitor:main`. Select **compare across forks** if your
branch does not appear. Creating a branch directly in Sideband's repository
requires write access; creating one in your fork does not.

## Set up

Follow [Build from source](README.md#build-from-source). You can do most work
on a Mac: the host runs there with a test pattern in place of the screen,
and the iPad app runs in the simulator. Windows-only code (DXGI capture, GPU encoders, input
injection, the virtual display) needs a Windows PC to run for real.

## Make a change

1. Create a topic branch from `main` in your fork and keep each pull request to one topic.
2. Match the code around you. Comments explain why, not what.
3. Add or update tests with the change. Logic with timers takes an injected
   clock, as the existing tests do.
4. Run these before you push. CI runs the same tests and lints:

   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   scripts/test_ios.sh             # iPad unit and UI tests, on a Mac
   ```

   If you changed `host/src/browser`, which is off by default, also run:

   ```bash
   cargo clippy -p eternal-host --all-targets --features browser-viewer --locked -- -D warnings
   cargo test -p eternal-host --features browser-viewer --locked
   ```

5. If you changed streaming, repair or input behavior, run
   `scripts/e2e_matrix.sh` too. CI records frame rates on slow hosted machines,
   so the 55 fps gate only runs locally.

## Protocol and shared behavior

The Windows host and the iPad app must agree byte for byte.

- Wire formats live in `proto/` and in `ios/EternalMonitor/Network/WireProtocol.swift`.
  Change both, and add golden vectors in `proto/testdata/` that both test suites read.
- `ios/EternalMonitor/Network/FrameAssembler.swift` defines fragment reassembly and
  repair. `proto/src/reassembly.rs` mirrors it, and `proto/testdata/repair_vectors.txt`
  holds traces that both must pass.
- New messages and fields must be negotiated with capability bits, so older builds
  ignore what they don't know.
- `proto/testdata/every_role.json` says what must be true for each device role with
  each mode of the computer. A new mode, role or `FEATURE_` bit needs its place there.
  `scripts/e2e_every_role.sh` lets the real app meet the real program by it.

## User-facing text

`SETUP.md` quotes the exact labels in both apps. If you rename a button, a setting
or an error message, update `SETUP.md` in the same pull request. Keep release notes
in `RELEASE_NOTES.md` and regenerate the TestFlight notes with
`python3 scripts/testflight_notes.py`.

## Keep private data out

Never commit pairing tokens, pairing codes, QR codes, host logs that contain them,
or screenshots of someone's desktop. The host log records the current pairing code.

## Pull requests

Describe what changed and why, and how you tested it: the commands you ran and,
for hardware changes, the GPU, Windows version and iPad model. Screenshots help for
UI changes. Draft pull requests are welcome if you'd like feedback early.

CI tests a draft on Linux, Windows, macOS and an iPad with iOS 18, so the
answer comes sooner. The small iPhone, the iPhone Duo, the oldest iOS, streaming
from the simulator and the browser viewer follow once you mark it ready for review.

## Maintainer review

EternalMonitor is maintained by Sideband Studio (hello@sideband.studio). Pull
requests into `main` require an approving review from a code owner listed in
[`.github/CODEOWNERS`](.github/CODEOWNERS), currently
[@whoisaldo](https://github.com/whoisaldo). New commits dismiss earlier
approvals. The rule also applies to other administrators. Only the maintainer
account has a review bypass, for its own changes while it is the sole
maintainer. All changes to `main` must still go through a pull request.

By contributing, you agree that your work is released under the
[MIT License](LICENSE).
