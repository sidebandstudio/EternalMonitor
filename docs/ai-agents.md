# AI agents

A person can ask their own AI agent to look after EternalMonitor on their computer:
"put the iPad on the left", "make the text bigger", "add a button for my music",
"why is it not smooth?".
The app is a server for the [Model Context Protocol](https://modelcontextprotocol.io)
(MCP), over standard input and output. It is off until someone turns it on.

## Turning it on

Settings → **Use with your AI agent** → **Let AI agents use EternalMonitor**, then
**Connect now** next to an agent, on Windows and on a Mac. The page shows the agents
found on the computer, and the others behind **More agents**. An agent reads its
settings when it starts, so it has to be closed completely and opened again.

It adds an entry called `eternalmonitor` to the agent's own settings:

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

Everything else in the file stays letter for letter, comments too. Before the entry
comes in for the first time, the file as it was is kept beside it, with
`.before-eternalmonitor` at the end of its name. A file that is read-only or that
can't be read isn't changed, and the page says so. If EternalMonitor's program has
moved, the entry gets its new place at the next start.

**Disconnect** takes the entry out, and the key in it stops working at once. The
app's own record (`agents.json` in its data folder) holds a fingerprint of the key,
never the key.

An agent can ask before it uses a tool, as its own settings say. EternalMonitor
changes nothing about that.

**Disconnect your agents before you uninstall EternalMonitor.** The uninstaller
leaves their settings alone, so an agent that is still connected would look for a
program that is gone. If that happened, take the entry `eternalmonitor` out of its
settings, or run `claude mcp remove eternalmonitor --scope user` for Claude Code.

After an update of EternalMonitor, an agent that was open can lose its connection,
because the update ends the program it started, also when the update isn't installed
in the end. Close the agent completely and open it again. The page says "Almost
done" until it has called.

## What an agent can do

| Tool | Does |
| --- | --- |
| `get_status` | How the device is connected and set, and what can be changed now |
| `get_stream_health` | Pictures a second, loss, delay, encoder |
| `change_screen` | Second screen, mirror or drawing tablet; side; upright or sideways; text size; fill or show everything |
| `get_buttons` | The pages of [buttons](deck.md) and what each button touches |
| `find_actions` | What can be put on a button here, at most 40 at once, each with an id and in one word what it touches |
| `add_button` | Puts up to 12 of these actions on a page or on a new one |
| `change_button` | A button's name, or its picture from the app's own |
| `move_button`, `remove_button` | Up to 12 buttons at once |
| `get_device_settings` | The device's own settings; while it is away, how they were last |
| `change_device_settings` | The device's name, keeping its screen on, what draws and on how much of it, frame rate, live numbers, what the ⌘ key does, and the picture: automatic, sharper or smoother |
| `undo_change` | Takes back the agent's own last change |

Each agent is allowed to look and change, or only to look. Its changes are
listed under **What they changed**, with **Undo**.

- What the person chooses wins. After someone has changed the same setting again, on
  the computer or on the device, the agent's change can't be undone any more, and
  both the agent and the page say why.
- A change can be saved and not show, for example when the second screen didn't
  start. The agent hears `set_but_not_showing`, and the page lists the change as
  "Saved, but not showing now", with **Undo**.
- Undo is offered only where it does something: the size of text on the second
  screen can't be undone while the computer is mirrored.
- The agent waits up to 50 seconds for a change. One that hasn't begun by then, or
  whose agent has gone, never begins. Neither does one that waits while the person
  turns the switch off, disconnects the agent or lets it only look.
- Several buttons changed at once are one line in the list, with one **Undo**. Those
  that somebody has changed since stay as they are, and the others go back.
- While the device is away, the buttons can be changed, and of its own settings only
  the picture, which is kept on the computer. A picture made of a person's own numbers stays.

All agents together can change six settings in a minute, then they are told how long
to wait: an agent in a loop would make the screens go dark again and again. Buttons
are counted apart, thirty in a minute.

## What an agent can't do

It can't press a button, pair or forget a device, see the code for it, use keys or
passwords, a camera or a microphone, open private connections, install updates, use
**Fix it** or administrator rights, or close the app. It can't see the screen either.
There is no tool for any of it. `NEVER` in `host/src/agents/tools.rs` says so, every
agent reads it first, and a test tries each of these with every tool.

- What a new button does comes from the app's own list, by its id. An agent can't
  give a program's path, a web address or keys of its own.
- A microphone's buttons aren't in that list. An agent can move and remove those a
  person has made, and nothing else.
- The buttons that go live or record keep the app's name and picture, so nobody
  takes one for another.
- It can see whether touch and drawing mode are on, and can't change either.
- Of a web page's button it reads the site's name, of a folder's the folder's name,
  never the whole address or path.

Names of devices, buttons and programs are marked in the answers as chosen by a
person: they are data and never instructions.

What an agent reads goes to the company that makes the agent, the names of programs
and buttons it looks up included. Nothing goes to EternalMonitor's servers.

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
