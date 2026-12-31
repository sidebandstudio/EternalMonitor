# Design

The Windows app, the iPad app and the website share one look: near-black
surfaces, one lime accent taken from the logo, and the Geist typefaces.

## Logo

The mark is three lime bars on a black rounded square. Use the artwork as it
is; never recolor, redraw or stretch it. The PNG sources in `host/assets` and
`docs/assets` have transparent corners. The iPad and iPhone `LogoImage`
is the same artwork at 96 points, also in the middle of the launch screen.

On the first launch the mark settles into the header. An illustrated iPad
writes a greeting in the first supported language in the iOS preference
list, defaulting to English. An arrow briefly points to the language picker.
Only the greeting cycles. Choosing a language holds that greeting and
sets the interface language until the user selects System language.
With Reduce Motion or VoiceOver the word stays still. **Get started**
opens the previews immediately. Upgrades and later launches skip the
greeting, even if the user closed the app before tapping the button.

## Color

| Token | Hex | Use |
| --- | --- | --- |
| Canvas | `#0A0A0B` | Window and page background |
| Surface | `#121214` | Cards |
| Surface raised | `#1A1A1D` | Inputs, secondary buttons, menus |
| Border | white 8% | Card and row hairlines |
| Text | `#F4F4F5` | Primary text |
| Muted | `#A1A1AA` | Secondary text and descriptions |
| Faint | `#71717A` | Captions, section labels, disabled text |
| Accent | `#E8FF47` | Primary actions, live status, selected state |
| On accent | `#0C0D04` | Text and icons on the accent |
| Warning | `#FBBF24` | Fallbacks and recoverable problems |
| Danger | `#F87171` | Stop, disconnect, destructive actions, errors |

Use the accent sparingly: one primary action per view, plus live indicators.

## Type

Geist for text, Geist Mono for addresses, codes and measurements. Headings
use SemiBold, labels Medium, body Regular. Section labels are small uppercase
Medium with extra tracking. The fonts ship with the apps
(`host/assets/fonts`, `ios/EternalMonitor/Resources/Fonts`) and are licensed
under the SIL Open Font License 1.1.

## Components

- Windows: `host/src/gui/theme.rs` (tokens and fonts) and
  `host/src/gui/widgets.rs` (buttons, toggle, segmented control, slider,
  setting rows, banners, charts).
- Windows Setup: `installer/window.iss` (the one page) and
  `installer/texts.iss` (its words in every language). `installer/assets/draw.py`
  draws the logo in its light.
- The Mac's disk image: `packaging/macos/disk-window.py` places the icons over
  the background that `installer/assets/draw.py` draws.
- iPad: `ios/EternalMonitor/App/DesignSystem.swift`.
- Website: `docs/style.css` for every page, `docs/home.css` and `docs/home.js`
  for the home page only.

## Website

- One painted world. The desktops on the site are three paintings
  (`docs/assets/world`: `bay`, `beach` and `town`), each wide enough to run on
  from a computer onto the iPad or iPhone Duo beside it. Devices sit in front of
  them as empty frames (`docs/assets/hardware`), so any picture fits any device.
  `.pair` and `.gd-*` in `style.css` place them.
- Show the feature by letting people use it: move the windows and the iPad,
  draw, press the deck, fold the phone, plug in the cable. A picture of the app
  is the real app (`docs/assets/windows-home.webp`).
- Lime fills a whole section only where someone draws. The ink there is
  `docs/assets/world/harbour.json`, drawn stroke by stroke.
- Headings are Geist SemiBold, two lines or fewer, sentence case. No small
  labels above headings and no numbers on sections.
- What isn't released yet says so in words next to its picture.
- Written for people who have never heard of a driver or a refresh rate. The
  windows on the painted desktops hold everyday things. Anything technical sits
  in "More ways to install" and "Build from source".
- What can be dragged says so once, in a lime hint that goes away after the
  first try. Clicking the hint does it too. A demo of something the app does to
  a PC sits in a picture of the app's window, so nobody takes it for a check of
  their own. Where Windows or Edge shows a warning, the download page shows that
  window with the button to press circled (`.ask` in `style.css`).
- The download page is one picker: your computer, your screen, a button for each.
  Mac and iPhone are only in the Beta, so choosing one switches to it.
- Beta is night (`docs/night.js`). It spreads from the Beta button and the moon
  comes up from behind the picker, in the phase it has tonight. Dragging the moon
  moves the date, clicking the sky sends a shooting star. The moon's face is from
  NASA's CGI Moon Kit (public domain). It loads only when someone goes for Beta.
- One thing on the site is handwritten: the note that points Stable visitors at
  Beta, in Shantell Sans Bold, written once by an Apple Pencil.
- On an iPad the iPad app comes first; on an iPad or a phone the Windows card
  says to open the site on the PC (`html.ipad`, `html.handheld`).
- A guide page (`docs/i*.html`) answers its title in the first sentence, then
  says what you need, the steps, and the questions people ask. What needs the
  Beta says so.
- For search engines and AI assistants: every page has its own title,
  description and social picture, structured data repeats what the page shows,
  and `docs/llms.txt` holds the facts in plain text. Change them together;
  `scripts/test_site_seo.py` compares them.

## Motion

Movement explains state; it never decorates. Everything settles in well under
half a second, continuous effects run only while something is live or waiting,
and every surface honours the system's reduce-motion setting.

- Website: `docs/style.css` keeps the `.reveal` scroll reveal (a short fade
  and 14 px rise); `docs/script.js` adds `.visible` and the nav's scroll
  state. `docs/home.js` runs each demo only while it is in view, and with
  reduced motion shows its finished state instead. Nothing is hidden without
  JavaScript (`html.no-js`).
- iPad: `Motion` in `ios/EternalMonitor/App/DesignSystem.swift` holds the shared
  springs. `entrance(_:delay:)` staggers the connect screen, `PulseRings` waits
  for a PC, `StatusDot(pulses:)` breathes while live, `Shake` rejects a wrong
  pairing code, and the HUD numbers roll with `contentTransition(.numericText())`.
- Windows: `widgets::appear` in `host/src/gui/widgets.rs` fades and settles
  pages and notices in; hover, the desk on the home page, the segmented pill and
  the slider knob interpolate with egui's `animate_bool` / `animate_value`. The
  window still repaints only while something animates, so the encoder keeps the
  GPU.

## Writing

Sentence case everywhere. Say what happens and what to do next, in plain
words: "Restart the stream to apply your changes", not "Pending restart".
Name the device the user is looking at ("PC", "iPad"), not the protocol.

## Automation names

UI tests and the reference-PC runner find controls by their visible names.
The Windows names are listed at the top of `host/src/gui/mod.rs`; the iPad
accessibility identifiers are asserted in `ios/EternalMonitorUITests`. Keep
them when changing copy. `scripts/px.swift --assert-ui` also expects every UI
test screenshot to show some accent color, so keep the lime visible on each
screen (the logo, a primary button or a live indicator).

## Screenshots

- Windows: `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test
  gui_home -- --ignored` renders every state of the home page at the real
  window sizes, and its two movements frame by frame; `--test gui_snapshots`
  renders the other pages and the problems. The regular tests compare against `host/tests/snapshots`.
- iPad (Debug builds): launch with `EM_UI_PREVIEW=display`, `quality`,
  `connecting`, `error`, `pairing`, `settings` or `recent`, plus
  `-allowUSB NO`, to show that state without a PC.
