#!/usr/bin/env python3
"""Check i18n/whats-new, what each release says about itself.

  check_whats_new.py             check every file; the release in the tree must have one
  check_whats_new.py --news V    print what docs/latest.json says about release V

One file per release, <version>.json, read by the Windows and Mac app
(host/src/whats_new.rs), the iPhone and iPad app (Core/WhatsNew.swift) and
latest_json.py. "size" is "big" (a page with cards), "small" (one line) or
"nothing" (nothing anyone would notice). "reason" is the best thing about it,
a whole sentence for the offer. Each of the "things" is new, better or fixed, "for" some of the apps,
with a "title". One with a "scene" and a "text" has a card on the page. Fixes
never have one: they are listed together, in one closed line. "try" names the
place "Try it" leads to. No file names a Beta or TestFlight.
"""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
LANGUAGES = ("en", "es", "ar", "zh-Hans", "hi", "ru", "ja", "pt-BR", "fr", "de", "ko")
KINDS = ("new", "better", "fixed")
APPS = ("windows", "mac", "linux", "ipad", "iphone")
# What each app can draw, and where it can lead.
SCENES = {
    "windows": {"desk", "fix", "iphone", "buttons", "cable"},
    "linux": {"desk", "fix", "iphone", "buttons", "cable"},
    "mac": {"desk", "iphone", "buttons", "cable"},
    "ipad": {"bar", "text", "pen", "buttons", "fingers", "auto"},
    "iphone": {"bar", "text", "buttons", "fingers", "auto"},
}
PLACES = {
    "windows": {"home", "connect", "fix", "buttons"},
    "linux": {"home", "connect", "fix", "buttons"},
    "mac": {"home", "connect", "buttons"},
    "ipad": set(),
    "iphone": set(),
}
CARDS = 5
FIXES = 8
LONGEST = {"title": 70, "text": 130, "reason": 64}
VERSION = re.compile(r"\d+\.\d+")
# The files are inside the App Store app, which must not speak of test versions.
BETA = re.compile(r"\bbeta|\bbêta|testflight|\bбета|ベータ|베타|बीटा|بيتا|تجريبي|测试版", re.I)
PLURALS = {
    "en": {"one", "other"}, "es": {"one", "other"}, "ar": {"one", "two", "few", "many", "other"},
    "zh-Hans": {"other"}, "hi": {"one", "other"}, "ru": {"one", "few", "many"}, "ja": {"other"},
    "pt-BR": {"one", "other"}, "fr": {"one", "other"}, "de": {"one", "other"}, "ko": {"other"},
}


def has_card(thing):
    return thing.get("kind") != "fixed" and "scene" in thing


def check_words(where, words, kind):
    if not isinstance(words, dict):
        yield f"{where} must hold a text per language"
        return
    for language in LANGUAGES:
        text = words.get(language)
        if not isinstance(text, str) or not text.strip():
            yield f"{where} has no {language}"
        elif text != text.strip() or any(ord(c) < 32 for c in text):
            yield f"{where}, {language}: must be one trimmed line"
        elif len(text) > LONGEST[kind]:
            yield f"{where}, {language}: {len(text)} characters, at most {LONGEST[kind]}"
        elif kind != "text" and VERSION.search(text):
            yield f"{where}, {language}: names a version, not what gets better"
        elif kind == "reason" and text[-1] not in ".!。！।":
            yield f"{where}, {language}: must be a sentence with its full stop"
    for language in set(words) - set(LANGUAGES):
        yield f"{where} has the unknown language {language}"


def check_release(name, data):
    """Every problem of one release's file."""
    if not isinstance(data, dict):
        yield f"{name}: must be an object"
        return
    size, things = data.get("size"), data.get("things", [])
    if size not in ("big", "small", "nothing"):
        yield f"{name}: size must be big, small or nothing"
    if size == "nothing":
        if things:
            yield f"{name}: a release with nothing to notice names no things"
        return
    if not isinstance(things, list) or not things:
        yield f"{name}: empty. If nobody notices anything, its size is \"nothing\""
        return
    yield from check_words(f"{name}: reason", data.get("reason"), "reason")
    ids = set()
    for thing in things:
        what = f"{name}: {thing.get('id')}"
        if not isinstance(thing.get("id"), str) or thing["id"] in ids:
            yield f"{what}: needs an id of its own"
        ids.add(thing.get("id"))
        unknown = set(thing) - {"id", "kind", "for", "scene", "try", "title", "text"}
        if unknown:
            yield f"{what}: unknown keys {sorted(unknown)}"
        if thing.get("kind") not in KINDS:
            yield f"{what}: kind must be one of {', '.join(KINDS)}"
        apps = thing.get("for")
        if not isinstance(apps, list) or not apps or not set(apps) <= set(APPS):
            yield f"{what}: for must list some of {', '.join(APPS)}"
            continue
        yield from check_words(f"{what}: title", thing.get("title"), "title")
        if "text" in thing:
            yield from check_words(f"{what}: text", thing["text"], "text")
        if thing.get("kind") == "fixed" and {"scene", "try", "text"} & set(thing):
            yield f"{what}: a fix is one line in the list, without a card"
        if ("scene" in thing) != ("text" in thing):
            yield f"{what}: a card has both a scene and a text"
        if "try" in thing and "scene" not in thing:
            yield f"{what}: only a card has \"Try it\""
        for app in apps:
            if "scene" in thing and thing["scene"] not in SCENES[app]:
                yield f"{what}: the {app} app can't draw {thing['scene']}"
            if "try" in thing and thing["try"] not in PLACES[app]:
                yield f"{what}: the {app} app has no {thing['try']} to try"
    for app in APPS:
        mine = [thing for thing in things if app in thing.get("for", ())]
        cards, fixes = sum(map(has_card, mine)), sum(thing.get("kind") == "fixed" for thing in mine)
        if cards > CARDS:
            yield f"{name}: {cards} cards on the {app} app, at most {CARDS}"
        if fixes > FIXES:
            yield f"{name}: {fixes} fixes on the {app} app, at most {FIXES}; name the ones people met"
        if size == "small" and cards:
            yield f"{name}: a small release has no cards ({app})"
    if size == "big" and not any(map(has_card, things)):
        yield f"{name}: a big release has a card"


def check_plurals(words):
    for name, forms in words.items():
        for language, needed in PLURALS.items():
            there = set(forms.get(language, {}))
            if there != needed:
                yield f"words.json: {name}, {language}: has {sorted(there)}, needs {sorted(needed)}"


def problems(root=ROOT):
    folder = root / "i18n/whats-new"
    version = re.search(r'^version = "([^"]+)"', (root / "host/Cargo.toml").read_text(encoding="utf-8"), re.M)[1]
    release = version.partition("-")[0]
    files = {path.stem: path for path in folder.glob("*.json") if path.stem != "words"}
    if release not in files:
        yield f"i18n/whats-new/{release}.json is missing: what does release {release} bring?"
    apps = {"host/src/whats_new.rs": "{}.json"}
    for name, path in sorted(files.items()):
        if not re.fullmatch(r"\d+\.\d+\.\d+", name):
            yield f"{path.name}: must be named after a release"
        text = path.read_text(encoding="utf-8")
        try:
            data = json.loads(text)
        except ValueError as error:
            yield f"{path.name}: {error}"
            continue
        yield from check_release(path.name, data)
        for app, form in apps.items():
            if form.format(name) not in (root / app).read_text(encoding="utf-8"):
                yield f"{app} does not name {path.name}"
    for path in sorted(folder.iterdir()):
        if named := BETA.search(path.read_text(encoding="utf-8")):
            yield f"{path.name}: names {named[0]}, and the App Store app carries this file"
    yield from check_plurals(json.loads((folder / "words.json").read_text(encoding="utf-8")))


def news(version, root=ROOT):
    """windows.news of docs/latest.json: what the offer of `version` says, by language, or None."""
    path = root / f"i18n/whats-new/{version}.json"
    if not path.exists():
        return None
    data = json.loads(path.read_text(encoding="utf-8"))
    if data["size"] == "nothing":
        return None
    things = [thing for thing in data["things"] if "windows" in thing["for"]
              and (data["size"] == "small" or has_card(thing) or thing["kind"] == "fixed")]
    return {language: {"reason": data["reason"][language],
                       "things": [[thing["kind"], thing["title"][language]] for thing in things]}
            for language in LANGUAGES}


def main(argv):
    if argv[:1] == ["--news"] and len(argv) == 2:
        print(json.dumps(news(argv[1]), ensure_ascii=False, indent=2))
        return 0
    if argv:
        sys.exit(__doc__)
    found = list(problems())
    for problem in found:
        print(f"FAIL: {problem}", file=sys.stderr)
    if not found:
        print("What's new: every release says what it brings, in every language")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
