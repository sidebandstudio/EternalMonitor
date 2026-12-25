# Contributing to EternalMonitor

Thanks for helping. You don't need to know Rust or Git to contribute.

## Pick what you like doing

- **Report a problem.** Open an [issue](https://github.com/sidebandstudio/EternalMonitor/issues/new/choose) for a bug or an idea.
- **Fix a sentence in the docs.** Click **Edit this page** on any page at [eternalmonitor.dev/docs](https://eternalmonitor.dev/docs/) to propose a change right in GitHub.
- **Translate.** Both apps and the website come in 11 languages. Open an issue or pull request to fix wording or add a language.
- **Test your devices.** Send a [compatibility report](https://github.com/sidebandstudio/EternalMonitor/issues/new?template=compatibility.yml) with your computer, iPad or iPhone and how it ran. No code needed.
- **Write code.** Pick a [good first issue](https://github.com/sidebandstudio/EternalMonitor/labels/good%20first%20issue) for something small, or check [ROADMAP.md](ROADMAP.md) for larger work. For big changes, open an issue or ask on the [Sideband Discord](https://discord.gg/Xc7NykBZ6z) first so we agree on the approach.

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

## What happens next

Someone reads every pull request and replies.

EternalMonitor is maintained by Sideband Studio (`hello@sideband.studio`). Pull requests into `main` require an approving review from a code owner in [`.github/CODEOWNERS`](.github/CODEOWNERS), currently [@whoisaldo](https://github.com/whoisaldo). New commits dismiss earlier approvals, and the rule applies to other administrators too. Only the maintainer account has a review bypass for its own changes while it is the sole maintainer. All changes to `main` still go through a pull request.

By contributing, you agree that your work is released under the [MIT License](LICENSE).

## Rules that protect the apps

- **Change the protocol on both sides.** Wire formats live in `proto/` and `ios/EternalMonitor/Network/WireProtocol.swift`. Update both and add golden vectors in `proto/testdata/` that both suites read.
- **Keep reassembly in sync.** `ios/EternalMonitor/Network/FrameAssembler.swift` and `proto/src/reassembly.rs` mirror each other. Both must pass `proto/testdata/repair_vectors.txt`.
- **Negotiate new fields.** Gate new messages and fields behind capability bits so older builds ignore what they don't know.
- **Keep exact labels in sync.** The docs quote exact button, setting and error labels. If you rename one, update the docs in the same pull request. Update `RELEASE_NOTES.md` for user-visible changes and run `python3 scripts/testflight_notes.py` to refresh TestFlight notes.
- **Keep private data out.** Never commit pairing tokens, pairing codes, QR codes, host logs containing them or screenshots of someone's desktop. The host log records the current pairing code.
