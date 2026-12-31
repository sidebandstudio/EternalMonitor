# Settings in the update manifest

`latest.json` (https://eternalmonitor.dev/latest.json) can change a few
behaviours without a release. One rule decides what may go here: **remote
config never blocks or degrades a PC or iPad that works.** It may only

- stage the soft update prompt over a few days,
- lengthen a timeout, up to a bound, but never shorten it below today's
  default (a shorter wait would fail PCs and iPads that are slow but work),
- start Second screen sessions in the mirror on narrowly named hardware
  where the second screen is known not to start, which the user can always
  override with Fix it or Try again,
- choose how the PC's window draws (DX12 or Vulkan, on its own graphics
  card) on a named graphics vendor and driver range, from the next launch,
  below the user's own choice and the PC's memory of renderers that crashed,
- send the USB cable through Apple Devices again, should the PC's own way to
  the iPad stop working. The cable then works as it did before 0.4, and the PC
  offers to install Apple Devices. This is the one setting that a running app
  follows as soon as it reads it: at its daily update check, and with automatic
  checks on also when it is about to take an iPad and the last reading is more
  than six hours old. The cable doesn't wait for that. From then on the app
  takes no iPad its own way, and a picture that runs goes on until its cable
  ends. Back to its own way it goes with its next launch.

It has no minimum version, no forced update or downgrade, and nothing else
that is turned off for everyone. Every field is optional.
An app that finds a field missing, malformed, out of range or from a newer
config schema uses its built-in default for it and says so in one log line
per launch: `remote_config=applied …` or `remote_config=defaults reason=…`
(`missing`, `invalid`, `schema`, `unreadable`, `stale`). No ids or names are
logged.

Apps from before these fields ignore them: both parsers skip unknown keys
(tested against a copy of the 0.3.3 parsers and
`proto/testdata/latest_remote_config.json`). `scripts/check-versions.sh`
and `scripts/latest_json.py` (`--rollout-start`/`--rollout-days`,
`--windows-config`, `--ipad-config`) check every field with the same code,
`scripts/manifest_fields.py`, so a manifest with a bad value can't be
published. The
top-level `schema` stays 1; a newer one would stop old apps' update checks.

## Fields

| Field | Type | Range | Default (missing or bad) |
| --- | --- | --- | --- |
| `windows.note`, `ipad.note` | string | 1–200 characters, no control, format or line/paragraph separator characters (Unicode Cc, Cf, Zl, Zp) | no note |
| `windows.news` | `{ "en": { "reason": "…", "things": [["new", "…"]] }, … }` | the 11 languages; each text as for `note`; `new`, `better` or `fixed`; at most 20 things | the offer says only that the version is ready |
| `windows.rollout`, `ipad.rollout` | `{ "start": "YYYY-MM-DDTHH:MM:SSZ", "days": N }` | `days` 0–14 | everyone at once |
| `windows.config.schema`, `ipad.config.schema` | integer | 1 | whole `config` ignored |
| `windows.config.attach_timeout_s` | integer seconds | 30–60 | 30 |
| `windows.config.second_screen_rules` | list of rules | at most 8 | no rules |
| `windows.config.renderer_rules` | list of rules | at most 8 | no rules |
| `windows.config.cable_uses_apple_devices` | boolean | `true` or `false` | `false`: no Apple Devices needed |
| `ipad.config.first_frame_timeout_s` | integer seconds | 10–20 | 10 |

### Staged update prompt

Each install takes a fixed place in the ramp from the first 8 bytes of
SHA-256(`"{version}/{id}"`), so a different set goes first each release.
The PC's id is a random value kept in `update-state.json` that is never
sent. The iPad reuses its diagnostics installation id, which diagnostics
uploads carry; the rollout only hashes it on the iPad and sends neither the
id nor the hash. An install
whose place is a share *p* of the ramp sees the prompt at
`start + p × days`; before `start` nobody does, and from `start + days`
everybody. `check-versions.sh` refuses a `start` more than 14 days ahead;
an app that still sees one (a clock set back) shows the prompt at once.
Once an install's prompt has shown for a release, it keeps showing for that
release, whatever the clock does later. A rollout saved with an earlier
check is held to the same limits when it is read back.

Only the automatic prompt waits: the PC's line about the update and the
iPad's banner. Check now, Update now, the PC's notice about a version
mismatch, Settings on both apps and the download page always offer the newest
version.

### What the update brings

`news` is what the PC says about the update before it is installed. Nobody
writes it by hand: `scripts/latest_json.py publish` takes it from the
release's file in `i18n/whats-new/`, which also is the app's What's new page.
PCs from before it, and iPads, ignore it.

### Attach and first-picture timeouts

`attach_timeout_s` is how long the PC waits for the virtual display to
attach after its driver starts (`ETERNAL_VDD_TIMEOUT_SECS` still wins).
`first_frame_timeout_s` is how long the iPad waits for the first picture
after connecting. Both apply from the app's next launch. Each may only be
raised: a value below today's default (30 s, 10 s) is out of range and
ignored, since a shorter attach wait would fail PCs that attach late and #108
would then remember that failure, and a shorter first-picture wait would cut
off slow connections and could stop the iPad's automatic reconnects.

### Second screen rules

```json
{
  "gpus": ["intel", "nvidia"],
  "gpu_driver": { "gpu": "nvidia", "min": "32.0.15.6000", "max": "32.0.15.6099" },
  "display_driver": { "min": "25.7.0", "max": "25.7.99" },
  "windows": { "min": "26100.0", "max": "26100.2999" }
}
```

- `gpus` is the exact set of graphics vendors the PC has, from `amd`,
  `intel`, `nvidia` and `qualcomm`. Windows' software renderer doesn't
  count; a PC with any other graphics adapter matches no rule.
- `gpu_driver` is required: one graphics driver release of a vendor in
  `gpus`, which every card of that vendor must have. Both ends have four
  numbers, equal in the first three, and the last differs by at most 99.
  NVIDIA's last number is its release (32.0.15.6094 is 560.94), so this
  is one release branch such as 560.xx; for Intel and AMD it is a handful
  of builds. So no rule matches every PC of a vendor.
- At least one of `display_driver` and `windows` is required as well.
  `display_driver` is an exact virtual display driver version or a patch
  range: two to four numbers, equal but for the last (25.7.0 to 25.7.99).
  The driver Setup installs reads as 26.12.3.103, and the one that Setup up to
  0.3.8 installed as 25.05.03.
  `windows` is one Windows build with a range of its updates (26100.0 to
  26100.2999, build.UBR). Combined with the driver release, no rule
  matches every PC on a Windows release.
- Ranges are inclusive, `min` ≤ `max`, and an unknown version never matches.
- A rule with a key the app doesn't know is ignored, so a newer constraint
  can't widen it on an older app. More than 8 rules: none apply. The PC's
  parser (`host/src/remote_config.rs`) and `check-versions.sh` apply the
  same limits.

On a matching PC in Second screen mode, the first connection of an app run
saves a `hardware_rule` failure without turning the driver on, so it is
handled like a failure the PC remembers: the iPad gets the mirror, the
home page shows the notice with Fix it, and the host tries by itself
after the usual waits (1 h, then 6 h, …).

A PC where the second screen has shown a picture, with or without a rule
then, or where Fix it or Try again started it, is exempt from every rule for good
(`second-screen-rule.json`, keyed by its graphics cards, so a driver or
Windows update keeps it): a rule never moves a PC that works into the
mirror. Mirror mode is never affected, and Second screen is never hidden.
When the manifest drops the rule, or the PC is exempt, a saved
`hardware_rule` failure is forgotten at the next launch, in that app run
even if the state file can't be cleared yet.

### Window renderer rules

A driver that crashes the PC's window at start can be steered to another
backend without a release. Example: if NVIDIA drivers 32.0.15.8000 to
32.0.15.8099 crashed the window in Vulkan, draw with DX12 there:

```json
"renderer_rules": [
  {
    "vendor": "nvidia",
    "driver": { "min": "32.0.15.8000", "max": "32.0.15.8099" },
    "backend": "dx12"
  }
]
```

A rule only has an effect when it names the backend the PC would not choose
on its own. On its own, the PC draws on an AMD or NVIDIA card with Vulkan,
and on an Intel card with DX12. It falls back to the other one where that
backend isn't listed, lacks the window's features or failed before, and an
Intel card with an identical second card uses Vulkan. So a useful rule is
`amd` or `nvidia` → `dx12`, or `intel` → `vulkan`. `intel` → `dx12` and
`amd` or `nvidia` → `vulkan` only restate the default: the PC already draws
that way wherever the rule could.

- `vendor` is `amd`, `intel` or `nvidia`.
- `driver` is optional: a Windows driver version range with inclusive
  bounds, `min`, `max` or both. Each bound has four numbers, and `min` ≤
  `max`. Without `driver`, the rule names every driver of that vendor. The
  PC compares the bounds with the driver version DXGI reports for the card,
  which is how its renderer crash memory keys drivers. A card whose driver
  version isn't known only matches a rule without a range.
- `backend` is `dx12` or `vulkan`, on the card the window would draw on.
  Never `warp`: Windows' software renderer would draw a working PC slowly,
  and a slow window still starts, so the PC's crash memory would never set
  it aside. A `warp` rule is ignored, and `check-versions.sh` refuses it.
  WARP stays the PC's own last fallback and a choice under Advanced.
- Driver versions use ASCII digits `0`–`9` only, as the PC reads them.
- A rule with a key or value the app doesn't know is ignored, so a newer
  constraint can't widen it on an older app. More than 8 rules, or
  `renderer_rules` that isn't a list: none apply. As with
  `second_screen_rules`, `check-versions.sh` refuses the whole manifest for
  any bad rule.

A rule applies **at the next launch only**: the window's renderer is chosen
when it starts, from the last manifest the update check saved, and a running
window never changes renderer. The rule is matched against the graphics card
the window would draw on anyway (the built-in choice decides, for example
the NVIDIA card on a laptop that also has an Intel or AMD iGPU), and the
first rule that names its vendor and driver applies.

What decides the window's backend, highest first:

1. the `WGPU_BACKEND` environment variable;
2. Settings > Advanced > Window drawing, when it isn't Automatic.
   A chosen backend that already failed to start the window is set aside,
   as before, and the built-in choice draws, without any rule: the user
   chose not to leave the window to the PC;
3. the PC's renderer crash memory: a rule never draws with a backend that
   failed on that card and driver before, even one the PC would retry
   after some clean launches;
4. a matching remote rule;
5. the built-in choice.

A rule can only choose among the backends the PC lists for that card. It is
ignored when its backend isn't listed (for example after the PC narrowed
itself to DX12), when the backend lacks the features the window needs
(Intel's old Vulkan drivers, issue #59), on a PC with two cards of the same
model, or when the PC can't remember a crash under it: its start marker
couldn't be saved, or its renderer history can't be (`no_marker`). Each
launch logs one line when a rule names the card: `renderer_rule
applied=nvidia:32.0.15.8034->dx12`, or `renderer_rule ignored
reason=env|choice|set_aside|unavailable|incapable|twin_gpus|no_marker
rule=…`. Nothing else about the card is logged.

**A bad rule costs at most one failed start per driver version.** The
launch it steers leaves the same start marker as any other, and a rule only
draws once that marker is saved and the renderer history saves too. If the
window never appears, the next launch records that backend as failed on
that card and driver, ignores the rule (`reason=set_aside`) and draws as
before. A launch that can't save the history keeps the marker, so a later
one counts the crash. The record stays until that backend draws on that driver, the user
resets crash avoidance under Window drawing, or the driver changes. A new
driver the rule still names gets one try of its own.

**A crash after the window started isn't remembered.** The start marker
goes once the window has drawn for 3 seconds and 10 frames. A backend that
crashes after that is not counted as a failed start, so a rule whose backend
crashes later in a session keeps applying, and could crash the app on every
launch. Write rules only for drivers that crash the window as it starts,
and remove a rule from `latest.json` when field diagnostics show crashes
later in sessions under it. Until the PC checks the manifest again, the user
gets out by choosing another backend in Settings > Advanced > Window
drawing, which no rule overrides.

The PC saves the manifest's values in `remote-config.json` after each check
and applies them at the next launch for up to 14 days, all but
`cable_uses_apple_devices: true`, which a running app follows at once. With automatic
checks off, or offline for longer, it returns to the defaults.

## Optional Beta suggestions

The Windows connection check looks up [beta-fixes.json](beta-fixes.json)
only after the user clicks **Check for a fix**. It requests the same static
file for every issue. The request does not include a support ID, version
or diagnosis. Each entry in the schema 1 `fixes` array has three fields.

| Field | Meaning |
| --- | --- |
| `issue` | One observed condition. The UI currently looks up `second_screen_tasks`, `second_screen` or `usb_service`. |
| `affected` | Exact Windows app versions for which the fix is relevant. |
| `beta` | The new Windows Beta version containing the change. |

Add a mapping only when the change is in the published Beta. Remove it
when the fix ships to all affected builds. The client requires a newer
Beta and an exact match with the currently published, signed Beta manifest.
A stale entry therefore disappears when the Beta advances. An empty
`fixes` array is valid. The file cannot supply a link or installer.
**View Beta** opens the existing GitHub Beta page. The user must still
choose a download and the update channel stays unchanged.
