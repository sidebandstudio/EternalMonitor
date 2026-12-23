#!/usr/bin/env python3
"""Check that relative links in the tracked Markdown files point at real files.

Reads inline links and images, `[text](path)` and `![alt](path)`, and
reference definitions, `[id]: path`. A path is relative to the file it is in,
or to the repository root when it starts with "/", as on GitHub. The target
may be a file or a folder, but it must be inside the repository. Links with a
scheme (https:, mailto:), //host links and #anchor-only links are skipped, and
so is anything in a fenced code block, a code span or an HTML comment.

This reads the Markdown the docs use, not all of CommonMark. It doesn't check
that an #anchor exists, read HTML attributes (<img src>, <a href>), or treat
indented text as a code block. An unbracketed path with a space is not a link
on GitHub, so it isn't one here. Letter case matters only where the filesystem
says so, which includes CI on Linux.
"""
import html
import os
import pathlib
import re
import subprocess
import sys
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parents[1]
# A fence may sit in a quote or a list item. A backtick fence's info string
# has no backticks; otherwise the line holds a code span.
FENCE = re.compile(r"((?:\s|>|[-*+]\s|\d+[.)]\s)*)(`{3,}(?=[^`]*$)|~{3,})")
# Lines that end the paragraph before them: blank, or a list item, heading or
# table row. A stray backtick or bracket has no effect past its own block.
BLOCK_START = re.compile(r"[\s>]*(?:$|[-*+]\s|\d+[.)]\s|#{1,6}\s|\|)")
# An escaped character, or a run of backticks up to the next run as long.
CODE_SPAN = re.compile(r"\\.|(`+)(?!`)(.+?(?<!`)\1(?!`))?", re.S)
COMMENT = re.compile(r"<!--.*?-->", re.S)
DEFINITION = re.compile(r"^[ \t>]*\[(?!\^)(?:\\.|[^\[\]\\])+\]:[ \t]*", re.M)
BRACKETED = re.compile(r"<((?:\\.|[^<>\\\n])*)>")
TITLE = r"""(?:\s+(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\((?:\\.|[^()\\])*\)))?"""
INLINE_END = re.compile(TITLE + r"\s*\)", re.S)
DEFINITION_END = re.compile(TITLE + r"[ \t]*$", re.S | re.M)
ESCAPED = re.compile(r"\\([!-/:-@\[-`{-~])")
# Two characters or more, so a Windows drive (C:\) is not a scheme.
EXTERNAL = re.compile(r"[A-Za-z][A-Za-z0-9+.-]+:|//")


def _blank(text):
    """Spaces in place of text, with its line breaks kept."""
    return re.sub(r"[^\n]", " ", text)


def _without_fences(text):
    lines, fence, quoted = [], None, False
    for line in text.split("\n"):
        if fence and quoted and not line.lstrip().startswith(">"):
            fence = None  # the quote ended, and its code block with it
        if fence:
            if re.fullmatch(rf"[\s>]*{fence[0]}{{{len(fence)},}}\s*", line):
                fence = None
            line = _blank(line)
        elif opening := FENCE.match(line):
            fence, quoted = opening[2], ">" in opening[1]
            line = _blank(line)
        lines.append(line)
    return "\n".join(lines)


def _blocks(text):
    """(offset, text) for each run of lines that inline Markdown can span."""
    start = end = 0
    for line in text.splitlines(keepends=True):
        if end > start and BLOCK_START.match(line.rstrip("\n")):
            yield start, text[start:end]
            start = end
        end += len(line)
    if end > start:
        yield start, text[start:end]


def _without_code(text):
    """The text with code and comments blanked out, so offsets still hold."""
    text = "".join(
        CODE_SPAN.sub(lambda m: _blank(m[0]) if m[2] else m[0], block)
        for _, block in _blocks(_without_fences(text)))
    return COMMENT.sub(lambda m: _blank(m[0]), text)


def _destination(text, i):
    """(target, end) for the link destination starting at i, or None."""
    bracketed = BRACKETED.match(text, i)
    if bracketed:
        return bracketed[1], bracketed.end()
    start, depth = i, 0
    while i < len(text) and not text[i].isspace():
        if text[i] == "\\":
            i += 1
        elif text[i] == "(":
            depth += 1
        elif text[i] == ")":
            if depth == 0:
                break
            depth -= 1
        i += 1
    if depth or text.startswith("<", start):
        return None
    return text[start:i], i


def _inline_links(block):
    """(offset, target) for each [text](target), nested images included."""
    opened = i = 0
    while i < len(block):
        if block[i] == "\\":
            i += 1
        elif block[i] == "[":
            opened += 1
        elif block[i] == "]" and opened:
            opened -= 1
            if block.startswith("(", i + 1):
                start = i + 2
                while start < len(block) and block[start].isspace():
                    start += 1
                found = _destination(block, start)
                ending = found and INLINE_END.match(block, found[1])
                if ending:
                    yield start, found[0]
                    i = ending.end()
                    continue
        i += 1


def links(text):
    """(line number, target) for every link in a Markdown text, in order."""
    text = _without_code(text)
    found = [(offset + at, target) for offset, block in _blocks(text)
             for at, target in _inline_links(block)]
    for definition in DEFINITION.finditer(text):
        destination = _destination(text, definition.end())
        if destination and DEFINITION_END.match(text, destination[1]):
            found.append((definition.end(), destination[0]))
    return [(text.count("\n", 0, offset) + 1, target) for offset, target in sorted(found)]


def _inside(root, path):
    """Whether path is in root once its symlinks are followed."""
    return pathlib.Path(os.path.realpath(path)).is_relative_to(os.path.realpath(root))


def _problem(root, source, target):
    """Why a link in the file source is broken, or None."""
    target = html.unescape(ESCAPED.sub(r"\1", target))
    if EXTERNAL.match(target):
        return None
    path = urllib.parse.unquote(re.split(r"[?#]", target, maxsplit=1)[0])
    if not path:
        return None  # an anchor in the same file
    base = root if path.startswith("/") else source.parent
    resolved = pathlib.Path(os.path.normpath(base / path.lstrip("/")))
    if not resolved.is_relative_to(root):
        return "link leaves the repository"
    # os.path.exists is False, not an error, for a name the OS can't hold.
    if not os.path.exists(resolved):
        return "broken link"
    return None if _inside(root, resolved) else "link leaves the repository"


def markdown_files(root):
    """The tracked Markdown files, as POSIX paths relative to root."""
    listing = subprocess.run(["git", "ls-files", "-z", "--", "*.md"],
                             cwd=root, check=True, stdout=subprocess.PIPE).stdout
    return [name for name in listing.decode("utf-8").split("\0") if name]


def check(root=ROOT):
    """The list of problems; empty when every relative link resolves."""
    names = markdown_files(root)
    if not names:
        return ["no tracked Markdown files found"]
    problems = []
    for name in names:
        source = root / name
        if not _inside(root, source):
            problems.append(f"{name}: symlink leaves the repository")
            continue  # its links would end up in the CI log
        if not source.exists():
            continue  # deleted or renamed, but not staged yet
        for line, target in links(source.read_text(encoding="utf-8")):
            problem = _problem(root, source, target)
            if problem:
                problems.append(f"{name}:{line}: {problem}: {target}")
    return problems


def main():
    problems = check()
    for problem in problems:
        print(f"FAIL: {problem}")
    if problems:
        sys.exit(1)
    print("Relative links in the Markdown files resolve")


if __name__ == "__main__":
    main()
