#!/usr/bin/env python3
"""Write the licences of everything the Mac app contains into one file.

    licences.py ROOT LIBRARY_LICENCES OUT

ROOT is the repository and LIBRARY_LICENCES the folder build-ffmpeg.sh made.
The Rust packages are the ones the Mac host links, not those only used to
build or test it. Packages with the same text share it. One without a licence
file in it is named with the licence it states.
"""
import collections
import json
import os
import re
import subprocess
import sys

NAMES = re.compile(r"(licen[cs]e|copying|copyright|notice|^[ou]fl\b)(?!.*\.(rs|py|js|html)$)", re.I)
RULE = "\n" + "=" * 72 + "\n\n"


def read(path):
    with open(path, encoding="utf-8", errors="replace") as file:
        return file.read().strip()


def linked(metadata, root_package):
    """The packages reachable from `root_package` by normal dependencies."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    packages = {package["id"]: package for package in metadata["packages"]}
    host = next(p["id"] for p in packages.values() if p["name"] == root_package)
    seen, queue = {host}, [host]
    while queue:
        for dep in nodes[queue.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dep["dep_kinds"])
            if normal and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                queue.append(dep["pkg"])
    # What only runs in the compiler isn't in the app.
    kept = (packages[id] for id in seen)
    return [p for p in kept if not any("proc-macro" in t["kind"] for t in p["targets"])]


def texts(package):
    folder = os.path.dirname(package["manifest_path"])
    files = [os.path.join(where, name) for where, _, names in sorted(os.walk(folder))
             for name in sorted(names) if NAMES.search(name)]
    if package["license_file"]:
        files.append(os.path.join(folder, package["license_file"]))
    return [read(path) for path in dict.fromkeys(files) if os.path.isfile(path)]


def main():
    root, libraries, out = sys.argv[1:]
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1",
         "--filter-platform", "aarch64-apple-darwin", "--manifest-path", f"{root}/Cargo.toml"],
        check=True, capture_output=True, text=True).stdout)
    ours = set(metadata["workspace_members"])
    packages = [p for p in linked(metadata, "eternal-host") if p["id"] not in ours]
    packages.sort(key=lambda p: (p["name"], p["version"]))

    sections = [
        "EternalMonitor\n\n" + read(f"{root}/LICENSE"),
        "Geist and Geist Mono, the typefaces\n\n" + read(f"{root}/host/assets/fonts/OFL.txt"),
        "Noto Sans, the typefaces\n\n" + read(f"{root}/host/assets/fonts/Noto-OFL.txt"),
    ]
    for name in sorted(os.listdir(libraries)):
        sections.append(f"{os.path.splitext(name)[0]}\n\n" + read(os.path.join(libraries, name)))

    stated = [f"{p['name']} {p['version']}: {p['license'] or 'see its text below'}" for p in packages]
    sections.append("Rust packages\n\nThe Rust standard library: MIT OR Apache-2.0\n" + "\n".join(stated))
    users = collections.defaultdict(list)
    for package in packages:
        for text in texts(package):
            users[text].append(f"{package['name']} {package['version']}")
    for text, names in sorted(users.items(), key=lambda item: item[1]):
        sections.append(", ".join(dict.fromkeys(names)) + "\n\n" + text)

    intro = (
        "EternalMonitor contains the work of others. Their licences are below.\n\n"
        "The FFmpeg libraries in Contents/Frameworks are under the GNU Lesser General Public\n"
        "License 2.1 or later. Their source is at https://ffmpeg.org/releases/, and\n"
        "packaging/macos/build-ffmpeg.sh in\n"
        "https://github.com/sidebandstudio/EternalMonitor builds them from it. You may\n"
        "replace them with your own build. macOS only loads libraries signed by the same\n"
        "team as the app, so sign the app and its libraries again afterwards.\n"
    )
    with open(out, "w", encoding="utf-8") as file:
        file.write(intro + RULE + RULE.join(sections) + "\n")
    print(f"licences of {len(packages)} Rust packages and {len(os.listdir(libraries))} libraries")


if __name__ == "__main__":
    main()
