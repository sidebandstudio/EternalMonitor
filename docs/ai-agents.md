# AI agents

A person can ask their own AI agent to look after EternalMonitor on their computer:
"put the iPad on the left", "make the text bigger", "why is it not smooth?".
The app is a server for the [Model Context Protocol](https://modelcontextprotocol.io)
(MCP), over standard input and output. It is off until someone turns it on.

## Turning it on

Settings → **Use with your AI agent** → **Let AI agents use EternalMonitor**, then
**Connect now** next to Claude or Claude Code, on Windows and on a Mac. Claude has
to be closed completely and opened again; Claude Code has to be started again.

It adds an entry called `eternalmonitor` to the agent's own settings, and leaves
everything else in them as it is. A settings file that is read-only isn't
changed; the page says so. **Disconnect** takes the entry out, and the key in it
stops working at once. The app's own record (`agents.json` in its data folder)
holds a fingerprint of the key, never the key.

Uninstalling on Windows takes the entry out too. **On a Mac, disconnect your agents
before you delete EternalMonitor**: an agent that is still connected would look for a
program that is gone. If that happened, take the entry `eternalmonitor` out of its
settings, or run `claude mcp remove eternalmonitor --scope user` for Claude Code.

After an update of EternalMonitor, an agent that was open can lose its connection,
because the update ends the program it started, also when the update isn't installed
in the end. Close the agent completely and open it again. The page says "Almost
done" until it has called. If an update didn't finish while an agent was open, close
the agent and try the update again.

## What an agent can do

| Tool | Does |
| --- | --- |
| `get_status` | How the device is connected and set, and what can be changed now |
| `get_stream_health` | Pictures a second, loss, delay, encoder |
| `change_screen` | Second screen, mirror or drawing tablet; side; upright or sideways; text size; fill or show everything |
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

All agents together can
change six settings in a minute, then they are told to wait: an agent in a
loop would make the screens go dark again and again.

It can't see the screen, press keys, read the pairing code, connect or remove
a device, change who may connect, or install anything. There is no tool for it.

What an agent reads goes to the company that makes the agent. Nothing goes to
EternalMonitor's servers.

## How it works

The agent starts the app's own program with `--agent <place>` and its key in
`ETERNAL_AGENT_KEY`. That process opens no window. It speaks MCP with the agent
and passes each tool call to the open app over a named pipe (a socket file
outside Windows) that only the same user can open. The app answers in the
window's own pass, with the code the home page and the iPad's controls use, so
a change does the same whoever asks for it. An update on Windows ends these
processes, and only these, before it replaces the program.

The server speaks MCP 2026-07-28 and, for agents that begin with `initialize`,
2025-11-25 and earlier.

The code is in `host/src/agents` (server, channel, connecting) and
`host/src/gui/agent_asks.rs` (answers).
