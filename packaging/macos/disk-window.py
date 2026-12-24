#!/usr/bin/env python3
"""Say how the disk image's window looks: its size, the picture in it, and where the app
and Applications are. Finder reads that from the volume's .DS_Store.

  disk-window.py VOLUME      VOLUME is where the writable image is mounted

Finder itself isn't needed, so nothing appears on the screen. The two pictures come from
installer/assets/draw.py, and release-app.sh puts them on the volume as one file.
"""
import os
import pathlib
import plistlib
import struct
import sys

PICTURE = ".background.tiff"
# In points. The picture is a little taller than the window, whose title bar has another
# height in every macOS.
WINDOW = (660, 428)
ICON = 120
PLACES = {"EternalMonitor.app": (161, 175), "Applications": (499, 175)}

# Seconds from 1904, where the dates of HFS begin, to 1970.
HFS_DATE = 2082844800


def alias(volume, name):
    """The way to a file at the top of the volume, as Finder keeps it (an alias record, version 2)."""
    top, file = os.stat(volume), os.stat(volume / name)
    title = b"EternalMonitor"
    volume_date, file_date = (int(each.st_birthtime) + HFS_DATE for each in (top, file))
    record = struct.pack(
        ">h28pI2shI64pII4s4shhI2s10s", 0, title, volume_date, b"H+", 0, top.st_ino, name.encode(), file.st_ino,
        file_date, b"\0" * 4, b"\0" * 4, -1, -1, 0, b"\0\0", b"\0" * 10)
    wide = lambda text: struct.pack(">h", len(text)) + text.decode().encode("utf-16-be")
    for tag, value in ((0, title), (16, struct.pack(">Q", volume_date << 16)), (17, struct.pack(">Q", file_date << 16)),
                       (2, title + b":" + name.encode()), (14, wide(name.encode())), (15, wide(title)),
                       (18, b"/" + name.encode()), (19, b"/Volumes/" + title)):
        record += struct.pack(">hh", tag, len(value)) + value + b"\0" * (len(value) % 2)
    record += struct.pack(">hh", -1, 0)
    return struct.pack(">4shh", b"\0" * 4, len(record) + 8, 2) + record


def entry(name, what, kind, value):
    return struct.pack(">I", len(name)) + name.encode("utf-16-be") + what + kind + value


def blob(value):
    return struct.pack(">I", len(value)) + value


def store(entries):
    """A .DS_Store with everything in one page: a header, the list of blocks, the tree's description, the page."""
    page = struct.pack(">II", 0, len(entries)) + b"".join(entries)
    if len(page) > 4096:
        raise SystemExit("disk-window.py: more than one page")
    tree = struct.pack(">5I", 2, 0, len(entries), 1, 4096)
    # Where each block is, and the power of two that is its size: the list itself, the tree, the page.
    blocks = (2048 | 11, 32 | 5, 4096 | 12)
    root = struct.pack(">II", len(blocks), 0) + struct.pack(">256I", *blocks, *[0] * (256 - len(blocks)))
    root += struct.pack(">IB4sI", 1, 4, b"DSDB", 1)
    # One free block of every other size, up to 2 GB.
    for power in range(32):
        free = power in (6, 7, 8, 9, 10) or 13 <= power <= 30
        root += struct.pack(">II", 1, 1 << power) if free else struct.pack(">I", 0)
    out = bytearray(4 + 8192)
    out[0:36] = struct.pack(">I4sIII16s", 1, b"Bud1", 2048, 2048, 2048, b"\0" * 16)
    for at, block in ((32, tree), (2048, root), (4096, page)):
        out[4 + at:4 + at + len(block)] = block
    return bytes(out)


def main():
    volume = pathlib.Path(sys.argv[1])
    window = {
        "WindowBounds": "{{200, 160}, {%d, %d}}" % WINDOW, "ShowSidebar": False, "ContainerShowSidebar": False,
        "ShowToolbar": False, "ShowStatusBar": False, "ShowPathbar": False, "ShowTabView": False,
        "PreviewPaneVisibility": False, "SidebarWidth": 180}
    icons = {
        "viewOptionsVersion": 1, "backgroundType": 2, "backgroundImageAlias": alias(volume, PICTURE),
        "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0, "arrangeBy": "none",
        "gridOffsetX": 0.0, "gridOffsetY": 0.0, "gridSpacing": 100.0, "iconSize": float(ICON), "textSize": 14.0,
        "labelOnBottom": True, "showIconPreview": True, "showItemInfo": False, "scrollPositionX": 0.0,
        "scrollPositionY": 0.0}
    plist = lambda value: blob(plistlib.dumps(value, fmt=plistlib.FMT_BINARY))
    entries = [entry(".", b"bwsp", b"blob", plist(window)), entry(".", b"icvl", b"type", b"icnv"),
               entry(".", b"icvp", b"blob", plist(icons)), entry(".", b"vSrn", b"long", struct.pack(">I", 1))]
    for name in sorted(PLACES, key=str.lower):
        if not os.path.lexists(volume / name):
            raise SystemExit(f"disk-window.py: {name} is not on the volume")
        x, y = PLACES[name]
        entries.append(entry(name, b"Iloc", b"blob", blob(struct.pack(">IIIHH", x, y, 0xFFFFFFFF, 0xFFFF, 0))))
    (volume / ".DS_Store").write_bytes(store(entries))


if __name__ == "__main__":
    main()
