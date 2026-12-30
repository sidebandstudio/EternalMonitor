#!/usr/bin/env python3
"""Build and install the Linux host into the current user's Applications menu."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
APP = "com.eternal.monitor"
OWNER = "X-EternalMonitor-Managed=true"
LIBRARY = re.compile(r"ffmpeg-[a-zA-Z0-9.-]+/lib/lib\w+\.so\.\d+")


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
    print(f"Open EternalMonitor in Applications or run {program}")


def uninstall(base, menu, icon):
    manifest = base / "installed.json"
    libraries = inventory(base)
    check_folders(base, libraries)
    program = base / "bin" / "eternal-host"
    startup = xdg("XDG_CONFIG_HOME", ".config") / "autostart" / menu.name
    for entry in (menu, startup):
        if managed(entry) and f"Exec={quoted(program)} " in entry.read_text():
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
    args = parser.parse_args()
    if sys.platform != "linux" or os.geteuid() == 0:
        raise SystemExit("Run this as your regular Linux desktop user")
    data = xdg("XDG_DATA_HOME", ".local/share")
    base = data / APP
    menu = data / "applications" / (APP + ".desktop")
    icon = data / "icons/hicolor/256x256/apps" / (APP + ".png")
    if args.uninstall:
        uninstall(base, menu, icon)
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
