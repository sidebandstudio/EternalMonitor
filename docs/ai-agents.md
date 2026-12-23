# AI agents

A person can ask their own AI agent to look after EternalMonitor on their PC:
"put the iPad on the left", "make the text bigger", "why is it not smooth?".
The app is a server for the [Model Context Protocol](https://modelcontextprotocol.io)
(MCP), over standard input and output. It is off until someone turns it on.

## Turning it on

Settings → **Use with your AI agent** → **Let AI agents use EternalMonitor**, then
**Connect now** next to Claude or Claude Code. Claude has to be closed completely
and opened again; Claude Code has to be started again.

It adds an entry called `eternalmonitor` to the agent's own settings.
**Disconnect** takes it out, and the key in it stops working at once.
The app's own record (`agents.json` in its data folder) holds a fingerprint
of the key, never the key.

## What an agent can do

| Tool | Does |
| --- | --- |
| `get_status` | How the device is connected and set, and what can be changed now |
| `get_stream_health` | Pictures a second, loss, delay, encoder |
| `change_screen` | Second screen, mirror or drawing tablet; side; upright or sideways; text size; fill or show everything |
| `undo_change` | Takes back the agent's own last change |

Each agent is allowed to look and change, or only to look. Its changes are
listed under **What they changed**, with **Undo**. All agents together can
change six settings in a minute, then they are told to wait: an agent in a
loop would make the screens go dark again and again.

It can't see the screen, press keys, read the pairing code, connect or remove
a device, change who may connect, or install anything. There is no tool for it.

What an agent reads goes to the company that makes the agent. Nothing goes to
EternalMonitor's servers.

## How it works

The agent starts `EternalMonitor-host.exe --agent <place>` with its key in
`ETERNAL_AGENT_KEY`. That process opens no window. It speaks MCP with the agent
and passes each tool call to the open app over a named pipe (a socket file
outside Windows) that only the same user can open. The app answers in the
window's own pass, with the code the home page and the iPad's controls use, so
a change does the same whoever asks for it.

The server speaks MCP 2026-07-28 and, for agents that begin with `initialize`,
2025-11-25 and earlier.

The code is in `host/src/agents` (server, channel, connecting) and
`host/src/gui/agent_asks.rs` (answers).
