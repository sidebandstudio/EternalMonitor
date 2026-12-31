#!/usr/bin/env python3
"""Build and install the Linux host into the current user's Applications menu."""
import argparse
import grp
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
APP = "com.eternal.monitor"
OWNER = "X-EternalMonitor-Managed=true"
LIBRARY = re.compile(r"ffmpeg-[a-zA-Z0-9.-]+/lib/lib\w+\.so\.\d+")
# The program's own uninstall step (host/src/clean_up.rs) and its exit code
# when an AI agent kept its entry. The manifest says whether the installed
# program has the step, and which program that is: older ones don't.
CLEAN_UP = "--clean-up"
AGENT_KEPT = 3
# clean_up::WITHIN, and a little more.
CLEAN_UP_TAKES = 30
# All the program is started with. What it reads to find the agents' settings
# stays; what loads code into it or into the agents' commands doesn't.
KEPT_ENVIRONMENT = ("HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR",
                    "APPDATA", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR",
                    "CODEX_HOME", "COPILOT_HOME", "GEMINI_CLI_HOME", "CLAUDE_CONFIG_DIR")
# The names agents.json uses, and where each keeps the entry (docs/ai-agents.md).
AGENTS = {
    "claude": ("Claude", "claude_desktop_config.json"),
    "claude-code": ("Claude Code", "claude mcp remove eternalmonitor --scope user"),
    "codex": ("ChatGPT, Codex", "~/.codex/config.toml"),
    "cursor": ("Cursor", "~/.cursor/mcp.json"),
    "vs-code": ("VS Code", "~/.copilot/mcp-config.json"),
    "gemini-cli": ("Gemini CLI", "~/.gemini/settings.json"),
    "antigravity": ("Antigravity", "~/.gemini/config/mcp_config.json"),
    "other": ("Another agent", "wherever you added it"),
}


def xdg(name, default):
    directory = Path(os.environ.get(name, ""))
    return directory if directory.is_absolute() else Path.home() / default


def quoted(path):
    # Desktop entries have two layers of escaping, then field code expansion.
    if not path.is_absolute() or not str(path).isprintable():
        raise ValueError("Use an absolute installation path without control characters")
    escaped = re.sub(r'(["$\\\x60])', r'\\\1', str(path)).replace("%", "%%")
    return '"' + escaped.replace("\\", "\\\\") + '"'


def desktop(program):
    return f"""[Desktop Entry]
Type=Application
Name=EternalMonitor
Comment=Use your iPad as a second screen or drawing tablet
Exec={quoted(program)} --gui
Icon={APP}
Categories=Network;RemoteAccess;
Terminal=false
StartupWMClass=EternalMonitor
{OWNER}
"""


def managed(file):
    return file.is_file() and not file.is_symlink() and OWNER in file.read_text().splitlines()


def publish(source, destination):
    # Replace, never truncate an executable or library a running copy may use.
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        fresh = Path(tmp) / destination.name
        shutil.copyfile(source, fresh)
        fresh.chmod(source.stat().st_mode & 0o755)
        fresh.replace(destination)


def private_libraries(binary):
    # linux-cargo.sh may have used the system FFmpeg. Only copy libraries
    # from the exact local build referenced by this binary's relative RPATH.
    dynamic = subprocess.check_output(["readelf", "-d", binary], text=True)
    match = re.search(r"\$ORIGIN/\.\./(ffmpeg-[a-zA-Z0-9.-]+)/lib\b", dynamic)
    if match:
        folder = Path(match[1]) / "lib"
        found = False
        for lib in sorted((ROOT / "target" / folder).glob("lib*.so.*")):
            if LIBRARY.fullmatch(str(folder / lib.name)):
                found = True
                yield folder / lib.name
        if not found:
            raise SystemExit(f"Missing local FFmpeg libraries under {folder}. Rebuild the host.")


def inventory(base):
    """Read only our own manifest. Never follow a redirected bin or lib folder."""
    manifest = base / "installed.json"
    if base.is_symlink() or manifest.is_symlink() or not manifest.is_file():
        raise SystemExit(f"No managed installation in {base}")
    try:
        data = json.loads(manifest.read_text())
    except (ValueError, OSError) as error:
        raise SystemExit(f"Cannot read {manifest}: {error}") from error
    if not (isinstance(data, dict) and data.get("app") == APP
            and isinstance(data.get("libraries"), list)
            and all(isinstance(name, str) and LIBRARY.fullmatch(name)
                    for name in data["libraries"])):
        raise SystemExit(f"Leaving an unrecognized installation in {base}")
    return data["libraries"]


def check_folders(base, libraries):
    for path in [base, base / "bin", *(base / name for name in libraries)]:
        while path != base.parent:
            if path.is_symlink():
                raise SystemExit(f"Leaving a symbolic link in place at {path}")
            path = path.parent


def install(binary, base, menu, icon):
    program = base / "bin" / "eternal-host"
    launcher = desktop(program)
    if (menu.exists() or menu.is_symlink()) and not managed(menu):
        raise SystemExit(f"Leaving an existing desktop entry in place at {menu}")
    manifest = base / "installed.json"
    old = inventory(base) if base.exists() or base.is_symlink() else []
    if icon.is_symlink() or (icon.exists() and not manifest.is_file()):
        raise SystemExit(f"Leaving an existing icon in place at {icon}")
    base.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=base.parent) as tmp:
        staged = Path(tmp)
        host = staged / "bin" / "eternal-host"
        host.parent.mkdir()
        shutil.copy2(binary, host)
        libraries = list(private_libraries(binary))
        check_folders(base, libraries)
        for lib in libraries:
            publish(ROOT / "target" / lib, staged / lib)
        env = os.environ.copy()
        env.pop("LD_LIBRARY_PATH", None)
        subprocess.run([host, "--help"], env=env, check=True, stdout=subprocess.DEVNULL)
        entry = staged / menu.name
        entry.write_text(launcher)
        if shutil.which("desktop-file-validate"):
            subprocess.run(["desktop-file-validate", entry], check=True)
        record = staged / manifest.name
        managed_libs = sorted(set(old).union(map(str, libraries)))
        record.write_text(json.dumps({"app": APP, "libraries": managed_libs}))
        publish(record, manifest)
        for lib in libraries:
            publish(staged / lib, base / lib)
        publish(ROOT / "host/assets/icon_256.png", icon)
        publish(host, program)
        publish(entry, menu)
        # Only the program that is in its place now may be started to clean up.
        with open(program, "rb") as published:
            marker = {"arg": CLEAN_UP, "sha256": digest(published)}
        record.write_text(json.dumps({"app": APP, "libraries": managed_libs,
                                      "clean_up": marker}))
        publish(record, manifest)
    print(f"Open EternalMonitor in Applications or run {program}")


def digest(file):
    sha = hashlib.sha256()
    for chunk in iter(lambda: file.read(1 << 20), b""):
        sha.update(chunk)
    return sha.hexdigest()


def app_folder():
    """Where the app keeps its settings, as settings::app_data_dir finds it."""
    if os.environ.get("APPDATA"):
        return Path(os.environ["APPDATA"]) / "EternalMonitor"
    return xdg("XDG_CONFIG_HOME", ".config") / "EternalMonitor"


def connected_agents():
    """The AI agents the app's record names, with what it noted of each: {}
    without a record, None when it can't be read. For messages only."""
    try:
        record = json.loads((app_folder() / "agents.json").read_text())
    except FileNotFoundError:
        return {}
    except (OSError, ValueError):
        return None
    agents = record.get("agents", {}) if isinstance(record, dict) else None
    return dict(sorted(agents.items())) if isinstance(agents, dict) else None


def shown(text):
    """A name from a file, which can't change the terminal."""
    return text if text.isprintable() else text.encode("unicode_escape").decode()


def where(agent, connection):
    """The agent's name, and where to take the entry out: where the app wrote
    it, when its record says so."""
    name, usual = AGENTS.get(agent, (agent, "its own settings"))
    written = connection.get("written") if isinstance(connection, dict) else None
    files = written.get("files") if isinstance(written, dict) else None
    if not (isinstance(files, list) and files and all(isinstance(f, str) for f in files)):
        return shown(name), usual
    if agent == "claude-code":
        folder = written.get("claude_code")
        if isinstance(folder, str):
            return name, shown(f"CLAUDE_CONFIG_DIR={shlex.quote(folder)} {usual}")
        return name, usual
    return shown(name), shown(", ".join(files))


def own_group(gid):
    """Whether the group is this user's alone, as many distributions make one
    for each user, whose umask then lets the group write."""
    try:
        me = pwd.getpwuid(os.geteuid())
        group = grp.getgrgid(gid)
    except KeyError:
        return False
    others = [user for user in pwd.getpwall() if user.pw_gid == gid and user.pw_uid != me.pw_uid]
    return (gid == me.pw_gid and group.gr_name == me.pw_name
            and set(group.gr_mem) <= {me.pw_name} and not others)


def unsafe(path, ours):
    """Why someone else could change what is at `path`, or None. `ours`: in
    the installation, which only this user makes. Above it the system's
    folders belong to root, and a shared one like /tmp keeps what is others'."""
    try:
        info = os.lstat(path)
    except OSError:
        return f"{path} can't be checked"
    mode = info.st_mode
    if stat.S_ISLNK(mode):
        return f"{path} is a symbolic link"
    if not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
        return f"{path} is no file or folder"
    if info.st_uid not in ((os.geteuid(),) if ours else (os.geteuid(), 0)):
        return f"{path} belongs to someone else"
    shared = not ours and stat.S_ISDIR(mode) and mode & stat.S_ISVTX
    if mode & 0o002 and not shared:
        return f"everyone may change {path}"
    root = not ours and info.st_gid == 0
    if mode & 0o020 and not (shared or root or own_group(info.st_gid)):
        return f"a group may change {path}"
    if mode & (stat.S_ISUID | stat.S_ISGID) and stat.S_ISREG(mode):
        return f"{path} runs with other rights"
    return None


def startable(base, marker):
    """The program to start with --clean-up and None, or None and why not.

    Only the one this installation published, where it is, and only if
    nobody else could have changed it, its libraries, or a folder on the way
    to them. Links are followed only to find where the installation is."""
    if not (isinstance(marker, dict) and marker.get("arg") == CLEAN_UP
            and isinstance(marker.get("sha256"), str)):
        return None, "it was installed by a version without that step"
    real = Path(os.path.realpath(base))
    for path in [*reversed(real.parents), real]:
        why = unsafe(path, ours=path == real)
        if why:
            return None, why

    def stop(error):
        raise error

    try:
        for folder, dirs, files in os.walk(real, onerror=stop):
            for name in dirs + files:
                why = unsafe(Path(folder) / name, ours=True)
                if why:
                    return None, why
    except OSError as error:
        return None, f"{error.filename} can't be checked"
    program = real / "bin" / "eternal-host"
    try:
        descriptor = os.open(program, os.O_RDONLY | os.O_NOFOLLOW)
    except OSError:
        return None, f"{program} isn't there"
    with os.fdopen(descriptor, "rb") as file:
        if not os.fstat(file.fileno()).st_mode & 0o100:
            return None, f"{program} can't be started"
        if digest(file) != marker["sha256"]:
            return None, f"{program} isn't the program this installation put there"
    return program, None


def environment():
    """The person's own, without what loads code. Only whole paths in PATH."""
    env = {name: os.environ[name] for name in KEPT_ENVIRONMENT if name in os.environ}
    path = os.environ.get("PATH", "").split(os.pathsep)
    env["PATH"] = os.pathsep.join(folder for folder in path if os.path.isabs(folder))
    return env


def disconnect_agents(program, dry_run, why=""):
    """Takes the program out of the AI agents it was connected to, before it
    goes, and names those that are left for the person."""
    record = app_folder() / "agents.json"
    before = connected_agents()
    if before is None:
        print(f"Can't read {shown(str(record))}, so no AI agent was disconnected. "
              "Look for an eternalmonitor entry in your AI agents' settings.")
        return
    if not before:
        return

    def names(agents):
        return "; ".join(where(agent, before[agent])[0] for agent in agents)

    left = list(before)
    if program is None:
        print(f"No installed program here can disconnect these AI agents ({shown(why)}): "
              f"{names(left)}")
    elif dry_run:
        known = [agent for agent in left if agent in AGENTS and agent != "other"]
        if known:
            print(f"Would disconnect these AI agents: {names(known)}")
        left = [agent for agent in left if agent not in known]
        if not left:
            return
        print("Would leave these for you:")
    else:
        try:
            code = subprocess.run([program, CLEAN_UP], env=environment(), cwd=Path.home(),
                                  stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL, timeout=CLEAN_UP_TAKES).returncode
        except (OSError, subprocess.TimeoutExpired):
            code = None
        # It notes each one it disconnected, whatever came of the rest.
        after = connected_agents()
        if after is None:
            after = before
            print(f"Can't read {shown(str(record))} now, so it isn't known which AI agents "
                  "were disconnected.")
        gone = [agent for agent in before if agent not in after]
        left = [agent for agent in before if agent in after]
        if gone:
            print(f"Disconnected these AI agents: {names(gone)}")
        if not left:
            return
        if code not in (0, AGENT_KEPT):
            print("The installed program couldn't disconnect all AI agents.")
    if not dry_run or program is None:
        print("Remove the eternalmonitor entry from these AI agents' settings yourself, "
              "if it is there:")
    for agent in left:
        name, place = where(agent, before[agent])
        print(f"  {name}: {place}")
    print("Or install again and disconnect them on the app's AI agents page.")


def uninstall(base, menu, icon, dry_run=False):
    manifest = base / "installed.json"
    if not (base.exists() or base.is_symlink()):
        # Gone already, maybe by hand: the agents can still have its entry.
        disconnect_agents(None, dry_run, "it isn't installed")
    libraries = inventory(base)
    check_folders(base, libraries)
    program = base / "bin" / "eternal-host"
    startup = xdg("XDG_CONFIG_HOME", ".config") / "autostart" / menu.name
    entries = [entry for entry in (menu, startup)
               if managed(entry) and f"Exec={quoted(program)} " in entry.read_text()]
    # inventory() has read it. Never start an older program to find out.
    marker = json.loads(manifest.read_text()).get("clean_up")
    program_to_start, why = startable(base, marker)
    disconnect_agents(program_to_start, dry_run, why)
    if dry_run:
        files = [*entries, *(base / name for name in libraries), program, manifest]
        if not icon.is_symlink():
            files.append(icon)
        for path in files:
            if path.is_file():
                print(f"Would remove {path}")
        print("Nothing was changed.")
        return
    for entry in entries:
        entry.unlink()
    for relative in libraries:
        library = base / relative
        library.unlink(missing_ok=True)
        for directory in (library.parent, library.parent.parent):
            if directory.is_dir() and not any(directory.iterdir()):
                directory.rmdir()
    if not icon.is_symlink():
        icon.unlink(missing_ok=True)
    program.unlink(missing_ok=True)
    manifest.unlink()
    for directory in (program.parent, base):
        if directory.is_dir() and not any(directory.iterdir()):
            directory.rmdir()
    print("Removed EternalMonitor. Settings and paired devices are unchanged.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--uninstall", action="store_true", help="remove this user's installation")
    parser.add_argument("--dry-run", action="store_true",
                        help="with --uninstall: only list what would go")
    args = parser.parse_args()
    if args.dry_run and not args.uninstall:
        parser.error("--dry-run goes with --uninstall")
    if sys.platform != "linux" or os.geteuid() == 0:
        raise SystemExit("Run this as your regular Linux desktop user")
    data = xdg("XDG_DATA_HOME", ".local/share")
    base = data / APP
    menu = data / "applications" / (APP + ".desktop")
    icon = data / "icons/hicolor/256x256/apps" / (APP + ".png")
    if args.uninstall:
        uninstall(base, menu, icon, args.dry_run)
        return
    os.chdir(ROOT)
    subprocess.run(["scripts/linux-cargo.sh", "build", "--locked", "--release",
                    "-p", "eternal-host", "--bin", "eternal-host"], check=True)
    metadata = subprocess.check_output(["cargo", "metadata", "--format-version=1",
                                        "--no-deps", "--locked"])
    target = Path(json.loads(metadata)["target_directory"])
    install(target / "release" / "eternal-host", base, menu, icon)


if __name__ == "__main__":
    main()
