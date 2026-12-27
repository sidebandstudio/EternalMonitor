#!/usr/bin/env python3
"""Thank everyone who contributed, in README.md and its translations.

Run it now and then: python3 scripts/contributors.py

It asks GitHub who contributed, adds the people in CREDITED, saves their photos
in .github/contributors/ and writes them into each README between the two
comments. Everyone keeps their place and new people join at the end. Bots and
tools stay out. It needs gh, ffmpeg and cwebp. If anything fails, it writes nothing.
"""
import html
import json
import re
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO = "sidebandstudio/EternalMonitor"
START, END = "<!-- contributors:start -->", "<!-- contributors:end -->"
# Tools whose accounts GitHub calls users.
TOOLS = {"claude", "codex", "copilot", "cursoragent"}
# People who helped without code, so GitHub doesn't list them, and where they did.
CREDITED = {
    "Feycry": f"https://github.com/{REPO}/issues/469",  # Apple Pencil Pro double tap and squeeze, from drawing in Krita
}
SIZE = 192


def gh_get(path):
    return json.loads(subprocess.run(["gh", "api", "-X", "GET", path], check=True, capture_output=True).stdout)


def download(url):
    with urllib.request.urlopen(url, timeout=20) as response:
        return response.read()


def round_photo(data):
    """The photo as a round WebP, clear outside the circle. GitHub can't round it for us."""
    middle, edge = (SIZE - 1) / 2, SIZE / 2 + 0.5
    circle = (f"scale={SIZE}:{SIZE}:force_original_aspect_ratio=increase:flags=lanczos,crop={SIZE}:{SIZE},format=rgba,"
              f"geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='255*clip({edge}-hypot(X-{middle},Y-{middle}),0,1)'")
    with tempfile.TemporaryDirectory() as folder:
        photo, png, webp = (Path(folder) / name for name in ("photo", "round.png", "round.webp"))
        photo.write_bytes(data)
        subprocess.run(["ffmpeg", "-v", "error", "-i", photo, "-frames:v", "1", "-vf", circle, png], check=True)
        subprocess.run(["cwebp", "-quiet", "-q", "82", "-metadata", "none", png, "-o", webp], check=True)
        return webp.read_bytes()


def people(get, known):
    """(login, name, photo address) of everyone: those in known first, in that order."""
    accounts = get(f"repos/{REPO}/contributors?per_page=100")
    accounts = {a["login"].lower(): a for a in accounts if a["type"] == "User" and a["login"].lower() not in TOOLS}
    for login in CREDITED:
        if login.lower() not in accounts:
            accounts[login.lower()] = get(f"users/{login}")
    order = [login for login in known if login in accounts] + sorted(set(accounts) - set(known))
    for login in order:
        account = accounts[login]
        name = get(f"users/{account['login']}")["name"] or account["login"]
        yield account["login"], name.strip(), f"{account['avatar_url']}&s={SIZE}"


def update(root=ROOT, get=gh_get, fetch=download, cut=round_photo):
    readme, folder = root / "README.md", root / ".github" / "contributors"
    before, rest = readme.read_text(encoding="utf-8").split(START)
    block, after = rest.split(END)
    known = [login.lower() for login in re.findall(r'"https://github\.com/([\w-]+)"', block)]
    found = list(people(get, known))
    photos = {folder / f"{login.lower()}.webp": cut(fetch(photo)) for login, _, photo in found}
    lines = [f'<a href="https://github.com/{login}"><img src=".github/contributors/{login.lower()}.webp" width="64" height="64" '
             f'alt="{html.escape(name)}" title="{html.escape(name)}"></a>' for login, name, _ in found]
    lines.append('<a href="CONTRIBUTING.md"><img src=".github/contributors/you.svg" width="64" height="64" alt="You?" title="Join them"></a>')
    for path in set(folder.glob("*.webp")) - set(photos):
        path.unlink()
    for path, data in photos.items():
        path.write_bytes(data)
    block = START + "\n" + "\n".join(lines) + "\n" + END
    readme.write_text(before + block + after, encoding="utf-8")
    block = block.replace('src="', 'src="../').replace('"CONTRIBUTING.md"', '"../CONTRIBUTING.md"')
    for path in (root / "i18n").glob("README.*.md"):
        before, rest = path.read_text(encoding="utf-8").split(START)
        path.write_text(before + block + rest.split(END)[1], encoding="utf-8")


if __name__ == "__main__":
    if len(sys.argv) > 1:
        sys.exit(__doc__)
    update()
