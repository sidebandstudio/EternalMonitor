# Host GUI references

Three tests drive the real `AnalyzerApp` through AccessKit and draw it with WGPU on macOS. They use fixed statistics, a simulated iPad and a PC arrangement made up for the test. No real settings, network requests, displays or desktop inputs are involved.

`gui_home.rs` follows the home page from the first launch to the picture and back (`home-<state>.png`): the QR code, the four digits, the picture of the desk with the one question about opening when Windows starts, an iPad dragged and moved with the arrow keys, two PC screens, Mirror, Graphics tablet, an upright iPad with bigger text, each thing that can be in the way with its one button, a second screen that failed, Windows 10, a cable that isn't used, and waiting for an iPad that was here before.

`gui_snapshots.rs` covers the rest of the window: Settings with its connection, pairing, resolution, Listen on and Troubleshooting parts, the Performance page with the numbers, Check connection, the update banner and popup, the hardware fallback and hybrid laptop notices, the feedback panel, the GitHub star card, and the window's behaviour when it opens at sign-in.

`gui_languages.rs` draws Settings (`lang-<code>-settings.png`) and the home page at the window's smallest size (`lang-<code>-home-<state>.png`) in English, Arabic, Simplified Chinese, Hindi, Japanese, Korean, Russian and German. It drives them through the English AutomationIds (AccessKit `author_id`) every language keeps, checks that each translated widget is named by its translation (Arabic as written, not as drawn) while typed text stays as typed, that nothing on the home page covers anything else, and that a language picked in Settings applies at once. macOS system fonts stand in for the Windows ones (Hiragino Sans GB, Hiragino Sans, Apple SD Gothic Neo, Kohinoor Devanagari, Geeza Pro).

`gui_mac.rs` draws the Mac host's window (`mac-*.png`) and checks that it never starts the updater, leaves out what only works on Windows, and never says PC, Windows, or iPad without the iPhone. The other tests draw the Windows window.

A magenta rectangle covers the random pairing digits in the Settings pictures. The test checks that the displayed value matches the host's actual code before masking it.

Run `PKG_CONFIG_PATH=/opt/homebrew/opt/ffmpeg@7/lib/pkgconfig cargo test -p eternal-host --test gui_home` (and `--test gui_snapshots`, `--test gui_languages`, `--test gui_mac`). To accept an intentional visual change, prefix the command with `UPDATE_SNAPSHOTS=true`, inspect each changed image, then rerun without that variable. CI uploads the references and any `.new.png` or `.diff.png` images. The default per-pixel tolerance applies with zero allowed failed pixels.

For design review, `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test gui_home -- --ignored` renders the home page at the default window size, the minimum size and 2x scale, and the frames of the code turning into the iPad and of a drag. The same variable with `--test gui_snapshots` renders the other pages. Those images are not references and are never compared.
