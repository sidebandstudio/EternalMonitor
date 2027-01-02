# The deck

Buttons on the phone or tablet that act on the computer: volume, microphone,
music, shortcuts, programs, folders, web pages and OBS. They are a page of the
panel over the picture, or all the device shows (**Full screen**).

## Who knows what

The computer owns everything about the buttons (`host/src/deck`). The device
draws what it is told and sends which button was pressed.

- **Sources** (`source.rs`) offer buttons and carry them out. Every source is
  reached the same way: `offers`, `face` (name, picture and state) and `press`.
  A new one is a type that implements `Source` and one line where the
  computer's sources are listed. The rest of the deck needs no change.
- **The pages** (`book.rs`) are in `deck.json` beside `settings.json`.
- **`Deck`** (`mod.rs`) is the way in for the window, the device and anything
  else in the program: `view` reads the pages, `change` changes them and says
  what came of it, `press` presses.

Every source has a thread of its own (`work.rs`), so a player that doesn't
answer holds up nothing but its own buttons. After three seconds those say "No
answer". The computer is asked for its volume and the like only while someone
sees the buttons, four times a second.

The deck's own thread writes the file. Nothing else does: the loop that sends
the picture only takes what is ready. If the file can't be written, the window
and the device say that the change is gone after a restart.

## The file

```json
{
  "version": 1,
  "next": 12,
  "pages": [
    { "id": 1, "buttons": [
      { "id": 2, "do": { "by": "sound", "what": "volume" } },
      { "id": 3, "name": "Play", "picture": "star",
        "do": { "by": "keys", "what": "own", "with": { "mods": ["ctrl"], "key": "P" } } }
    ] }
  ]
}
```

It says what a button does by name, never how, so it holds nothing of this
computer but the programs someone chose. A button of a source this version
lacks stays where it is and says so. What a later version adds is kept. A file
with a higher `version` is left alone.

Numbers are never used twice: a press meant for a button that is gone reaches
no other.

## Fixed pages

On the computer, open **Change the buttons** and turn on **Fixed grid** under
the page tabs. On iPhone or iPad, open the Deck full screen, tap the pencil
and then **More**. If two pages are visible, choose a page first. Choose
**Fixed grid** and pick a size in **Columns × rows**. Use the same menu to
return to automatic sizing.

Drag a button into a gap, or open its menu and choose **Move to slot**.
Dropping onto a button on the same page swaps them if both fit. To add a
button, select an empty slot in the editor first. **Done** hides the plus
signs. The slots stay empty until someone fills them. Removing a button
leaves its neighbours in place. Fixed pages keep their rows and columns
when the device turns, including in the panel over a picture.

The file keeps its sequential list of real buttons. An optional page
`grid` holds `columns` and `rows` (one to six each, at most twelve cells).
Each button has a zero-based `slot`, counted across rows. A volume control
uses two cells, a player three. They cannot cross a row boundary. For
example, slot 11 is the last cell of both a 3 × 4 and a 4 × 3 page.
Older versions can read the list and ignore the placement fields. If an
older app adds a button, the new host finds an empty space for it.

## The Pencil's quick menu

A ring of four to eight actions that opens around the tip of an Apple Pencil,
on a device that draws or controls the computer (`pencil.rs`). It lies beside
the pages in `deck.json`, clockwise from the top:

```json
"pencil": { "places": [
  { "id": 8, "do": { "by": "pencil", "what": "brush" } },
  { "id": 9, "do": { "by": "pencil", "what": "key", "with": { "mods": [], "key": "P" } } },
  { "id": 10, "do": { "by": "keys", "what": "save" } },
  { "id": 11, "do": { "by": "pencil", "what": "eraser" } }
] }
```

An older version keeps this part and shows its pages as before. A part that
can't be read gives way to the first six actions, and the pages stay.

`pencil` is a source of its own, for what only makes sense there: the drawing
actions, a right-click where the tip was, and one key without Ctrl or Alt.
Drawing programs use such keys, but anywhere else they type a letter, so
**nothing of this source can be on a page**. The window and agents are offered
none of it and can't press or change it. A place can also have any button of
the pages that is one press: no Volume, no player, no going live.

The first keys are those most drawing programs start with: B, E, [ and ],
Ctrl+Z and Ctrl+Shift+Z, with Command on a Mac. They are pressed by what is
written on them, so Ctrl+Z is the key that says Z on a German keyboard, and a
[ that needs AltGr there, or Option on a Mac, is pressed with it.

Only a device whose session may control the computer can press or change the
menu. One that shows nothing but buttons can't. A right-click takes the way of
all input, with the place the tip had when the menu opened, and is answered
once it went out.

## Between device and computer

The device offers `FEATURE_DECK`, and `FEATURE_ONLY_DECK` when it wants no
picture. A paired device hears `HOSTCAP_DECK` in the answer. Then both sides
send `TALK` packets (0x24), an ordered and complete conversation inside the
session: pieces of a datagram each, repeated until the other side has them
(`proto/src/v2/talk.rs`). Every session has a talk of its own (`talks.rs`), and
it ends with the session.

The messages are JSON objects with one name each (`messages.rs` and
`ios/EternalMonitor/Core/Deck.swift`). A side skips names it doesn't know.

| From the device | |
| --- | --- |
| `hello` | the version, the language of its texts, whether the buttons are all it shows (`full`), and whether it has a Pencil's quick menu (`pencil`) |
| `look` | whether someone sees the buttons |
| `press` | the press's number, the button, which part, when, and what the person saw (`saw`). For a place of the quick menu also where the tip was (`tip`) |
| `draw` | one of the drawing actions by its name, for a gesture that needs no menu |
| `want` | pictures it doesn't have yet |
| `find` | what could be added, to a page or to the quick menu (`pencil`) |
| `change` | one change to the pages, or to the quick menu (`pencil`) |

| From the computer | |
| --- | --- |
| `pages` | the pages and their buttons, and the quick menu (`pencil`) for a device that has one. Without it the device knows that this computer has none |
| `state` | how buttons are now, those that changed. `tap` is what a press sends back as `saw` |
| `pc` | whether it takes presses, and why not |
| `done` | what came of a press or a change |
| `offers` | what could be added |
| `unsaved` | that the change just made couldn't be saved |
| `show` | nothing but the buttons, or the screen again (`full`). Only for a device that said `full` in its `hello` |
| a picture | a 1, the length of its id, the id, a PNG |

In a `pages` message an automatic page carries `grid: null`. If the field
is absent the device leaves grid editing off for that host. Three optional
`change` operations describe the edits. `grid` sets or clears a page's
dimensions. `add_at` selects a slot for a new offer, shortcut or web page.
`pin` gives the destination page, slot and button ID. A swap also names the
expected occupant in `swap`. The host validates the whole move before saving.

A press is looked at once more right before it is carried out. Nothing happens
if it is older than two seconds, if its session has ended, or while the
computer is locked. The device says "Not sent" only for a press that never left
it, and "No answer" when it can't know.

**Deck** on the computer's home page sends `show`. The device does what its own
button does: it comes back in a new session, with or without
`FEATURE_ONLY_DECK`. The choice is said again in that session if the message was
lost with the old one, for ten seconds. An older app gets no such card.

Each picture goes to a device once. Titles and names are cut to what a button
could ever show, and a list too long for one message ends with a note.

The device can add what the computer offered, a
shortcut or a web page. It can't name a program or a file.

## OBS

`obs.rs` and `obs/` talk to the WebSocket server OBS has brought since version
28, on this computer only. Someone turns it on in OBS and pastes its password
once. It is kept in `obs.json` beside `settings.json`: on Windows sealed for
this user of this computer, elsewhere in a file only this user can read. It is
never logged, and of an answer only its code is.

Going live and ending the stream take a second press, half a second to four
seconds after the first, so a double tap does neither. Ending a recording takes
one press, and the next second starts no new one. A press that saw something
else than what is true now does nothing. While OBS tries to reach the service
again, the button says "Reconnecting". What OBS says happened to a recording or
stream counts as it is: asked right then, it can still answer as before.

In OBS, turn on **Enable Replay Buffer** under **Settings → Output** and
choose how much to keep. Add **Replay buffer** and **Save replay** to the
Deck. The first starts or stops buffering. Its light follows OBS even when
you use OBS itself. The second saves the last moments while buffering is on.
It says **Replay saved** only when OBS confirms the save. The Deck keeps no
file path. If buffering is unavailable, the other OBS buttons still work.

## On Windows and on a Mac

`windows.rs` and `mac.rs` list the computer's sources. Both find programs, keep
their icons and open things through `explorer.rs`; how each system does it is a
`System`.

`speakers.rs` turns speakers and microphones off and on again; `mac/sound.rs`
and `windows/sound.rs` only tell it of the computer's devices. **Default mic**
controls just the system's default input. If you change it, the next press
uses the new input. On Windows, select your physical microphone as the default
to leave virtual cables alone. The original **Microphone** button turns off
all active inputs on Windows, including virtual ones, and all physical inputs
on a Mac. On brings back those it turned off, and
no other; if all were off for another reason, the one in use. A microphone goes
live only when somebody taps for it: those turned off here stay off when the
program ends, and `microphones-off.json` beside the settings tells the next
start which ones they are. After uninstalling they stay off too, until somebody
turns them on in Windows. Whoever quits meanwhile is asked once
(`gui/quit_ask.rs`), but not when the computer shuts down or an update installs.

In **Shortcuts**, **Switch apps** presses Alt+Tab on Windows or Command+Tab
on a Mac.

Windows brings a program to the front only for one that is in front itself or
just had input, so `windows/programs.rs` gives itself a mouse that didn't move.

A Mac's buttons ask for no permission.

- **Sound** (`mac/sound.rs`): the volume the Mac's own keys change. A device
  without a mute switch is turned off through its volume, which comes back
  afterwards. A monitor or speaker without a volume the Mac can set says to use
  its own buttons.
- **Programs** (`mac/programs.rs`): those in the two Applications folders, the
  user's own and Finder. A button keeps the program's bundle identifier, so an
  update or another folder doesn't matter.
- **Shortcuts and playing** (`mac.rs`) are keys, and need Accessibility like
  everything else that controls the Mac. Without it the buttons say so. The
  program never asks from here. Option alone types a character on a Mac, so it
  isn't enough for a shortcut.
- **What plays** isn't shown. macOS tells it only through a private interface.
  The first button is therefore Play or pause, without title and cover.

## Trying it

`Deck::sample` is a computer that is always the same, for tests and pictures
(`host/tests/gui_buttons.rs`, and `gui_quit.rs` for the question when quitting).
In a Debug build of the app, `EM_UI_PREVIEW=deck`,
`deck-panel` and `role` show the buttons without a computer.

These run only by hand, on a computer somebody is signed in to:

- `a_real_computer_answers` makes the sound quieter and turns it off for a
  moment, never louder, and puts it back. The microphone and the player only
  with `EM_DECK_ALL`.
- `a_signed_in_computer_opens_and_presses` opens the calculator and presses a
  shortcut only it hears.
- `a_real_obs_does_what_a_press_asks` wants an OBS nothing hangs on. It records
  for a moment and never goes live.
- `DeckRealPCTests` presses a real PC's buttons from a real iPad.
