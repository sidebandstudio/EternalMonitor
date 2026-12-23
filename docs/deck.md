# The deck

Buttons on the phone or tablet that act on the computer: volume, microphone,
music, shortcuts, programs, folders, web pages and OBS. They are a page of the
panel over the picture, or all the device shows (**Show only the buttons**).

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

One thread does the work. It asks the computer for its volume and the like only
while someone sees the buttons, four times a second.

## The file

```json
{
  "version": 1,
  "next": 7,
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

## Between device and computer

The device offers `FEATURE_DECK`, and `FEATURE_ONLY_DECK` when it wants no
picture. A paired device hears `HOSTCAP_DECK` in the answer. Then both sides
send `TALK` packets (0x24), an ordered and complete conversation inside the
session: pieces of a datagram each, repeated until the other side has them
(`proto/src/v2/talk.rs`). It ends with the session, so nothing pressed before a
break happens after it.

The messages are JSON objects with one name each (`messages.rs` and
`ios/EternalMonitor/Core/Deck.swift`). A side skips names it doesn't know.

| From the device | |
| --- | --- |
| `hello` | the version and the language of its texts |
| `look` | whether someone sees the buttons |
| `press` | the press's number, the button, which part, and when |
| `want` | pictures it doesn't have yet |
| `find` | what could be added |
| `change` | one change to the pages |

| From the computer | |
| --- | --- |
| `pages` | the pages and their buttons |
| `state` | how buttons are now, those that changed |
| `pc` | whether it takes presses, and why not |
| `done` | what came of a press or a change |
| `offers` | what could be added |
| a picture | a 1, the length of its id, the id, a PNG |

A press is dropped when it took more than two seconds, and nothing happens
while the computer is locked. The device can add what the computer offered, a
shortcut or a web page. It can't name a program or a file.

## OBS

`obs.rs` and `obs/` talk to the WebSocket server OBS has brought since version
28, on this computer only. Someone turns it on in OBS and pastes its password
once. It is kept in `obs.json` beside `settings.json`: on Windows sealed for
this user of this computer, elsewhere in a file only this user can read. It is
never logged. Going live takes a second press within three seconds.

## Trying it

`Deck::sample` is a computer that is always the same, for tests and pictures
(`host/tests/gui_buttons.rs`). In a Debug build of the app, `EM_UI_PREVIEW=deck`,
`deck-panel` and `role` show the buttons without a computer. The ignored test
`a_real_computer_answers` reads and changes this computer's sound and puts it
back. `a_signed_in_computer_opens_and_presses` opens the calculator and presses
a shortcut only it hears.
