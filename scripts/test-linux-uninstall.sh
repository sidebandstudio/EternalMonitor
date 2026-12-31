#!/usr/bin/env bash
# Uninstall a real build that AI agents were connected to, in a made-up home in
# a disposable VM. The record is of three versions: one that noted nothing of
# where (Cursor, Antigravity), one that noted only the files (Gemini CLI) and
# one that noted the entries as it left them. The app wrote with other
# CODEX_HOME and CLAUDE_CONFIG_DIR than the uninstall has, and the uninstall's
# point to another profile with the same entries. One entry is another copy's,
# and the person changed two. Only this installation's entries go, as the app
# left them, and the rest is named. No claude command is started, and what a
# later version wrote into the record stays. Then a program that isn't the one
# installed is never started.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 022
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
unset APPDATA CODEX_HOME CLAUDE_CONFIG_DIR COPILOT_HOME GEMINI_CLI_HOME
python3 scripts/install-linux.py
program=$(realpath "$XDG_DATA_HOME/com.eternal.monitor/bin/eternal-host")

# A claude command that would take the entry out of whichever settings its
# environment names. It must never start.
mkdir -p "$HOME/.local/bin"
cat >"$HOME/.local/bin/claude" <<'EOF'
#!/bin/sh
echo "$* [${CLAUDE_CONFIG_DIR-}]" >> "$HOME/claude.log"
exec python3 -I -c 'import json, sys
path = sys.argv[1]
data = json.load(open(path))
data["mcpServers"].pop("eternalmonitor", None)
json.dump(data, open(path, "w"))' "${CLAUDE_CONFIG_DIR:-$HOME}/.claude.json"
EOF
chmod 755 "$HOME/.local/bin/claude"

connect() {
    python3 -I - "$program" "$work" <<'EOF'
import copy, hashlib, json, sys
from pathlib import Path
program, work = sys.argv[1], Path(sys.argv[2])
settings = str((work / "config/EternalMonitor").resolve())
place = hashlib.sha256((program.lower() + "\n" + settings.lower()).encode()).hexdigest()[:24]
def entry(key, command=program, **more):
    return {"command": command, "args": ["--agent", place], "env": {"ETERNAL_AGENT_KEY": key},
            **more}
def unkeyed(made):
    made = copy.deepcopy(made)
    made["env"]["ETERNAL_AGENT_KEY"] = None
    return made
def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
def servers(**named):
    return json.dumps({"mcpServers": {"docs": {"url": "https://example.com"}, **named}})
def toml(key):
    return (f'model = "x"\n\n[mcp_servers.eternalmonitor]\ncommand = {json.dumps(program)}\n'
            f'args = ["--agent", "{place}"]\nenv = {{ ETERNAL_AGENT_KEY = "{key}" }}\n')
write(work / ".cursor/mcp.json", servers(eternalmonitor=entry("k-cursor", type="stdio")))
write(work / "codex-app/config.toml", toml("k-codex"))
write(work / "other-codex/config.toml", toml("k-codex"))
write(work / ".codex/config.toml", 'model = "usual"\n')
write(work / ".gemini/settings.json", servers(eternalmonitor=entry("another copy's", "/opt/em/eternal-host")))
vs = entry("k-vs", type="stdio", tools=["*"])
vs_edited = copy.deepcopy(vs)
vs_edited["env"]["RUST_LOG"] = "debug"
write(work / ".copilot/mcp-config.json", servers(eternalmonitor=vs_edited))
write(work / ".gemini/config/mcp_config.json",
      servers(eternalmonitor=entry("k-ag", disabled=True)))
claude_code = entry("k-claude", type="stdio")
for folder in ("claude-app", "other-claude", ""):
    write(work / folder / ".claude.json", servers(eternalmonitor=claude_code))
def connection(key, *files, claude_code=None, entries=None):
    made = {"key": hashlib.sha256(key.encode()).hexdigest(), "may_change": True, "seen": False}
    if files:
        made["written"] = {"files": [str(work / f) for f in files]}
    if claude_code:
        made["written"]["claude_code"] = str(work / claude_code)
    if entries:
        made["written"]["entries"] = entries
    return made
codex = {"command": program, "args": ["--agent", place], "env": {"ETERNAL_AGENT_KEY": "k-codex"}}
write(work / "config/EternalMonitor/agents.json", json.dumps({
    "version": "0.4.0", "on": False, "later": {"kept": True},
    "changes": [{"id": 7, "at": 1, "agent": "claude", "lens": {"a": 1}, "undone": False}],
    "agents": {
        "cursor": connection("k-cursor"),
        "antigravity": connection("k-ag"),
        "gemini-cli": connection("k-gemini", ".gemini/settings.json"),
        "codex": connection("k-codex", "codex-app/config.toml", entries=[unkeyed(codex)]),
        "vs-code": connection("k-vs", ".copilot/mcp-config.json", entries=[unkeyed(vs)]),
        "claude-code": connection("k-claude", "claude-app/.claude.json", claude_code="claude-app",
                                  entries=[unkeyed(claude_code)]),
        "other": {"key": "ab", "may_change": True, "seen": False, "note": "later"},
        "newer": {"key": "ab", "may_change": True, "seen": False},
    }}))
EOF
}

connect
before="$work/before"
for file in .codex/config.toml other-codex/config.toml .gemini/settings.json \
    .copilot/mcp-config.json .gemini/config/mcp_config.json other-claude/.claude.json .claude.json; do
    mkdir -p "$before/$(dirname "$file")"
    cp "$work/$file" "$before/$file"
done
CODEX_HOME="$work/other-codex" CLAUDE_CONFIG_DIR="$work/other-claude" \
    LD_PRELOAD=/nonexistent/lib.so NODE_OPTIONS=--bogus LD_LIBRARY_PATH=/nonexistent \
    python3 scripts/install-linux.py --uninstall 2>/dev/null | tee "$work/said.txt"
python3 -I - "$work" "$before" <<'EOF'
import json, sys
from pathlib import Path
work, before = Path(sys.argv[1]), Path(sys.argv[2])
said = (work / "said.txt").read_text()
read = lambda name: (work / name).read_text()
for name in (".cursor/mcp.json", "claude-app/.claude.json"):
    assert "eternalmonitor" not in read(name) and "docs" in read(name), (name, read(name))
assert read("codex-app/config.toml") == 'model = "x"\n', read("codex-app/config.toml")
# Another profile's, another copy's, and those the person changed stay as they were.
for name in (".codex/config.toml", "other-codex/config.toml", ".gemini/settings.json",
             ".copilot/mcp-config.json", ".gemini/config/mcp_config.json",
             "other-claude/.claude.json", ".claude.json"):
    assert read(name) == (before / name).read_text(), name
assert not (work / "claude.log").exists(), read("claude.log")
record = json.loads(read("config/EternalMonitor/agents.json"))
assert sorted(record["agents"]) == ["antigravity", "newer", "other", "vs-code"], record
assert record["later"] == {"kept": True}, record
assert record["changes"] == [{"id": 7, "at": 1, "agent": "claude", "lens": {"a": 1},
                              "undone": False}], record
assert record["agents"]["other"]["note"] == "later", record
assert "Disconnected these AI agents: Claude Code; ChatGPT, Codex; Cursor; Gemini CLI" in said, said
assert f"VS Code: {work}/.copilot/mcp-config.json" in said, said
assert "Antigravity: ~/.gemini/config/mcp_config.json" in said, said
assert "Another agent: wherever you added it" in said and "newer: its own settings" in said, said
assert not (work / "data/com.eternal.monitor").exists()
EOF

# Another program in its place is never started.
python3 scripts/install-linux.py
connect
printf '\0' >> "$program"
python3 scripts/install-linux.py --uninstall | tee "$work/said.txt"
grep -q "isn't the program this installation put there" "$work/said.txt"
grep -q '"k-cursor"' "$work/.cursor/mcp.json"
echo "Linux uninstall: only this installation's entries went"
