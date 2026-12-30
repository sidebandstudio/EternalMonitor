---
title: Let your AI agent look after it
description: Connect Claude, Codex, Cursor, or another MCP AI agent to EternalMonitor on Windows or Mac to adjust your screen and Deck buttons.
keywords: ai agent, mcp server, claude code, codex, cursor, copilot, gemini cli, antigravity
---

Install [EternalMonitor 0.4 or later](install.md) on both devices.

You can connect an AI agent like Claude, Codex, or Cursor to EternalMonitor on Windows or Mac to check your stream, change screen settings, and manage Deck buttons.

This is off until you turn it on.

## What you can ask

- "Put the iPad on the left."
- "Make the text bigger."
- "Add a button for my music."
- "Why is it not smooth?"

## Turn it on and connect an agent

1. On your computer, open **Settings**, then **Use with your AI agent**.
2. Turn on **Let AI agents use EternalMonitor**.
3. Click **Connect now** next to your agent, or look under **More agents**.

   ![Cursor, in the list of agents on your computer: click Connect now.](pictures/ai-agents-connect.webp)
4. Close your agent completely and open it again so it reads the new settings.

Direct setup supports Claude, Claude Code, ChatGPT's desktop app and Codex, Cursor, VS Code with GitHub Copilot, Gemini CLI, and Antigravity. For another MCP agent, pick **Another agent**, click **Copy two lines**, and paste them into its MCP server settings.

Before changing an agent's settings file, EternalMonitor saves a copy beside it ending in `.before-eternalmonitor`.
EM Dev uses its own entry, `eternalmonitor-dev`, and saves a separate copy ending in `.before-eternalmonitor-dev`.

> **Note:** After an EternalMonitor update, an open agent can lose its connection. Close the agent completely and reopen it.

## What an agent can and can't do

Each agent can be set to look and change, or only look.

An agent can read connection status, stream health, device settings, and Deck buttons. It can switch between Second screen, Mirror, and Graphics tablet, change side, upright layout, text size, fit or fill, picture quality, frame rate, live numbers, device name, and the ⌘ key, and add, rename, move, or remove Deck buttons from EternalMonitor's action list.

An agent can't see your screen, press buttons, pair or forget devices, read pairing codes, use a camera or microphone, install updates, run **Fix it**, or close EternalMonitor. It can't change touch or Drawing mode, or rename or remove microphone, recording, or go-live buttons. What an agent reads goes to its maker, never to our servers.

## Undo and disconnect

Every agent change appears under **What they changed** with **Undo**; the ten newest show first, and up to 200 under **Show more**. Your own changes win, so if you changed a setting after the agent did, its older change can't overwrite yours.

Click **Disconnect** next to an agent to remove its entry and revoke its key at once. The Windows and Linux uninstallers remove unchanged entries that this installation added with **Connect now**. If you edited an entry or added one by hand, remove it yourself.

> **On a Mac**, disconnect each agent before deleting the app. If you already deleted it, remove only that build's entry from the agent's settings. For Claude Code, run `claude mcp remove eternalmonitor --scope user` for the regular app or `claude mcp remove eternalmonitor-dev --scope user` for EM Dev.
