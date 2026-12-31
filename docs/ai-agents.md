# AI agents

A person can ask their own AI agent to look after EternalMonitor on their computer:
"put the iPad on the left", "make the text bigger", "add a button for my music",
"why is it not smooth?".
The app is a server for the [Model Context Protocol](https://modelcontextprotocol.io)
(MCP), over standard input and output. It is off until someone turns it on.

## Turning it on

Settings → **Use with your AI agent** → **Let AI agents use EternalMonitor**, then
**Connect now** next to an agent on Windows, macOS or Linux. The page shows the agents
found on the computer, and the others behind **More agents**. An agent reads its
settings when it starts, so it has to be closed completely and opened again.

The regular app adds `eternalmonitor` to the agent's settings. EM Dev uses
`eternalmonitor-dev` so you can connect or disconnect either build independently.
If you used an earlier Dev build, check which program the old `eternalmonitor`
entry starts before removing it. The new Dev build leaves that entry alone.

| Agent | Where |
| --- | --- |
| Claude | `claude_desktop_config.json` in its settings folder, also in that of the Microsoft Store's |
| Claude Code | its own command, `claude mcp add`, for this user |
| ChatGPT's desktop app, Codex | `config.toml` in `~/.codex`, or in `CODEX_HOME` |
| Cursor | `~/.cursor/mcp.json` |
| VS Code with GitHub Copilot | `mcp-config.json` in `~/.copilot`, or in `COPILOT_HOME`; Copilot's command line reads it too |
| Gemini CLI | `.gemini/settings.json` in the home folder, or in `GEMINI_CLI_HOME` |
| Antigravity | `~/.gemini/config/mcp_config.json` |
| Another agent | nowhere: **Copy two lines** gives the command to start and the variable for its environment |

ChatGPT's desktop app and Codex are offered once the folder `~/.codex` is there. If
only the desktop app is on the computer and that folder isn't, use **Another agent**
and enter the two lines in its own settings for MCP servers. A folder that was moved
only in a shell's settings on a Mac isn't known to EternalMonitor: apps opened from the
Dock don't hear of it.

Everything else in the file stays letter for letter, comments too, and so does what
someone has added to the entry itself, for example that it is off. If an agent saves
its settings meanwhile, EternalMonitor begins again with what is in the file then. If the
agent doesn't let go of the file, or has emptied it and doesn't write the new text, it
stays as the agent left it and the page says so.
A file that is read-only, that can't be read, or that is a link to a place that can't be
reached now isn't changed either. If EternalMonitor's program has moved, the entry gets
its new place at the next start. If Claude has two settings files, both get the entry or
neither does.

When the page opens and the entry of a connected agent is gone from its settings, the
page says so and offers **Connect now** again.

**Disconnect** takes the entry out, and the key in it stops working at once. The
app's own record (`agents.json` in its data folder) holds a fingerprint of the key,
never the key, and where the entry was written and how it was left there. What a later
version of the app wrote into that record stays when an earlier one saves it.

An agent can ask before it uses a tool, as its own settings say. EternalMonitor
changes nothing about that.

Uninstalling on Windows, or on Linux with `scripts/install-linux.py --uninstall`, takes
the entry out of every connected agent too, whether or not your settings stay. It looks
where the app wrote the entry, also if `CODEX_HOME` or `CLAUDE_CONFIG_DIR`, say, is
different now, and takes out only an entry with that installation's key that starts that
installation's program, as the app left it. It changes Claude Code's settings file itself
and never starts the `claude` command. An entry of another copy of EternalMonitor stays,
and so does one you changed, its arguments, its environment or anything you added to it:
on Linux the uninstall names it for you. An agent connected with an earlier version, which
didn't note where, is disconnected only where the agent looks by default in your home, and
only if its entry has nothing but what EternalMonitor writes. What you entered yourself with **Another agent** is yours to take out. **On a Mac, disconnect your agents before you delete EternalMonitor**: an agent that
is still connected would look for a program that is gone. If that happened, take the entry
`eternalmonitor` out of its settings, or run `claude mcp remove eternalmonitor --scope
user` for Claude Code. For EM Dev, remove only `eternalmonitor-dev` or run
`claude mcp remove eternalmonitor-dev --scope user`.

After an update of EternalMonitor, an agent that was open can lose its connection,
because the update ends the program it started, also when the update isn't installed
in the end. Close the agent completely and open it again. The page says "Almost
done" until it has called. If an update didn't finish while an agent was open, close
the agent and try the update again.

### The copy of the old settings

Before the entry comes in, the file as it was is kept beside it, with
`.before-eternalmonitor` at the end of its name. Without that copy nothing is changed.
The first copy is never written over. If the file is different the next time an entry comes
in, that state is kept as `.before-eternalmonitor-2`, which a later one can replace.
EM Dev keeps its own copies with the suffixes `.before-eternalmonitor-dev` and
`.before-eternalmonitor-dev-2`.

If the file or its folder is a link, the copy lies beside the link and never where the
link leads, because many people keep these files in a synced or public folder. The copy
of a linked `~/.cursor`, for example, is `~/.cursor-mcp.json.before-eternalmonitor`.
The copies can hold keys, as the settings do. On macOS and Linux only this user
can read them. On Windows anyone who can read the settings can read the copies.

If the agent couldn't be connected, the copies are as they were before the try. After
**Disconnect** a copy that is the same as the settings file goes away. One that
differs stays, also when EternalMonitor is uninstalled. Delete it when you don't need it.

## What an agent can do

| Tool | Does |
| --- | --- |
| `get_status` | How the device is connected and set, and what can be changed now |
| `get_stream_health` | Pictures a second, loss, delay, encoder |
| `change_screen` | Second screen, mirror or drawing tablet; side; upright or sideways; text size; fill or show everything |
| `get_buttons` | The pages of [buttons](deck.md) and what each button touches |
| `find_actions` | What can be put on a button here, at most 40 at once, each with an id and in one word what it touches |
| `add_button` | Puts up to 12 of these actions on a page or on a new one |
| `change_button` | A button's name, or its picture from the app's own, except those of a microphone, recording and going live |
| `move_button`, `remove_button` | Up to 12 buttons at once |
| `get_device_settings` | The device's own settings; while it is away, how they were last |
| `change_device_settings` | The device's name, keeping its screen on, what draws and on how much of it, frame rate, live numbers, what the ⌘ key does, and the picture: automatic, sharper or smoother |
| `undo_change` | Takes back the agent's own last change |

Each agent is allowed to look and change, or only to look. Its changes are
listed under **What they changed**, with **Undo**. The page shows the ten newest, and up
to 200 behind **Show more**.

- What the person chooses wins. After someone has changed the same setting again, on
  the computer or on the device, the agent's change can't be undone any more, and
  both the agent and the page say why.
- A change can be saved and not show, for example when the second screen didn't
  start. The agent hears `set_but_not_showing`, and the page lists the change as
  "Saved, but not showing now", with **Undo**.
- Undo goes back step by step, for the person and for the agent. Only the newest change
  of each button and setting is compared with how it is now. The last change goes first,
  also when two agents took turns, and an agent undoes only its own.
- Undo is offered only where it does something: the size of text on the second
  screen can't be undone while the computer is mirrored. Where it can't, the line says
  why.
- A button that comes back has a new number, so a press meant for another reaches no
  wrong one.
- The agent waits up to 50 seconds for a change. One that hasn't begun by then, or
  whose agent has gone, never begins. Neither does one that waits while the person
  turns the switch off, disconnects the agent or lets it only look.
- Several buttons changed at once are one line in the list, with one **Undo**. Those
  that somebody has changed since stay as they are, and the others go back.
- While the device is away, the buttons can be changed, and of its own settings only
  the picture, which is kept on the computer. A picture made of a person's own numbers stays.

All agents together can change six settings in a minute, then they are told how long
to wait: an agent in a loop would make the screens go dark again and again. Buttons
are counted apart, thirty in a minute. An **Undo** counts as what it takes back. A
request that changed nothing counts only for the agent that made it.

## What an agent can't do

It can't press a button, pair or forget a device, see the code for it, use keys or
passwords, a camera or a microphone, open private connections, install updates, use
**Fix it** or administrator rights, or close the app. It can't remove or rename a button
for a microphone, for recording or for going live. It can't see the screen either.
There is no tool for any of it. `NEVER` in `host/src/agents/tools.rs` says so, every
agent reads it first, and a test tries each of these with every tool.

- What a new button does comes from the app's own list, by its id. An agent can't
  give a program's path, a web address or keys of its own.
- A microphone's buttons aren't in that list. An agent can move those a person has
  made, and nothing else.
- It can add a button that records or goes live, with the app's own name and picture.
  After that only the person can remove it, also with **Undo**: a finger that is used to
  the button must not find something else in its place.
- Nobody should take another button for one of these. So an agent can't choose their
  pictures, and can't give a name that has one of the app's own names for them in it, in
  any of its languages, whether in capitals, with spaces or marks, or with a number beside
  it. A few harmless names are refused with that, such as "Screen Recording".
- A name from an agent has only letters of the scripts of the app's languages (Latin,
  Cyrillic, Arabic, Devanagari, Korean, Japanese and Chinese), digits, spaces and ordinary
  punctuation, and no emoji. One word has letters of one script, so that none passes for
  another. The answer names the character that isn't possible. The person can give any
  name.
- It can see whether touch and drawing mode are on, and can't change either. Whether
  fingers work as a mouse or a touchscreen it neither sees nor changes.
- Of a web page's button it reads the site's name, of a folder's the folder's name,
  of a drive its letter, never the whole address or path. A page on the network at home
  is only "a page in the home network".

Names of devices, buttons and programs are marked in the answers as chosen by a
person: they are data and never instructions.

## What an agent sees

How the device is set, the buttons, and the names of the programs, folders and OBS
scenes on the computer. What an agent reads goes to the company that makes it. Nothing
goes to EternalMonitor's servers.

## How it works

The agent starts the app's own program with `--agent <place>` and its key in
`ETERNAL_AGENT_KEY`. That process opens no window. It speaks MCP with the agent
and passes each tool call to the open app over a named pipe (a socket file
outside Windows) that only the same user can open. The app answers in the
window's own pass, with the code the app's pages and the iPad's controls use, so
a change does the same whoever asks for it. An update on Windows ends these
processes, and only these, before it replaces the program.

The server speaks MCP 2026-07-28 and, for agents that begin with `initialize`,
2025-11-25 and earlier.

The code is in `host/src/agents` (server, channel, connecting) and
`host/src/gui/agent_asks.rs` (answers).
